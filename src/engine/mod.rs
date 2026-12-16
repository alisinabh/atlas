mod ip2location;
mod mmdb;

pub use ip2location::{Ip2LocationEngine, Product};
pub use mmdb::MmdbEngine;

use crate::{BoxError, network_utils::SpecialIPCheck};
use std::{error::Error, fmt, io::Write, net::IpAddr, path::Path, str::FromStr};

pub(crate) const MMDB_EXT: &str = "mmdb";

/// IP2Location's own database format
pub(crate) const BIN_EXT: &str = "bin";

/// The longest record that is written, as JSON. The largest record of a GeoLite2-City database has
/// 1824 bytes, so this only stops a database that is built to answer with a huge body.
pub const MAX_RECORD_BYTES: usize = 64 * 1024;

/// The `lookup_type` of a lookup request
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LookupType {
    AnonymousIp,
    Asn,
    City,
    ConnectionType,
    Country,
    DensityIncome,
    Enterprise,
    /// The record of an IP2Location BIN file of the product IP2Location
    Ip2Location,
    /// The record of an IP2Location BIN file of the product IP2Proxy
    Ip2Proxy,
    Isp,
    /// The record as it is stored in the database, whatever its layout
    Raw,
}

impl LookupType {
    /// Every lookup type, in the order of declaration: `ALL[lookup_type as usize] == lookup_type`
    pub const ALL: [Self; 11] = [
        Self::AnonymousIp,
        Self::Asn,
        Self::City,
        Self::ConnectionType,
        Self::Country,
        Self::DensityIncome,
        Self::Enterprise,
        Self::Ip2Location,
        Self::Ip2Proxy,
        Self::Isp,
        Self::Raw,
    ];

    /// The `lookup_type` of a request, the value that `from_str` parses
    pub fn as_str(self) -> &'static str {
        match self {
            Self::AnonymousIp => "anonymous_ip",
            Self::Asn => "asn",
            Self::City => "city",
            Self::ConnectionType => "connection_type",
            Self::Country => "country",
            Self::DensityIncome => "density_income",
            Self::Enterprise => "enterprise",
            Self::Ip2Location => "ip2location",
            Self::Ip2Proxy => "ip2proxy",
            Self::Isp => "isp",
            Self::Raw => "raw",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidLookupType;

impl fmt::Display for InvalidLookupType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("invalid lookup_type")
    }
}

impl Error for InvalidLookupType {}

impl FromStr for LookupType {
    type Err = InvalidLookupType;

    fn from_str(lookup_type: &str) -> Result<Self, Self::Err> {
        match lookup_type {
            "anonymous_ip" => Ok(Self::AnonymousIp),
            "asn" => Ok(Self::Asn),
            "city" => Ok(Self::City),
            "connection_type" => Ok(Self::ConnectionType),
            "country" => Ok(Self::Country),
            "density_income" => Ok(Self::DensityIncome),
            "enterprise" => Ok(Self::Enterprise),
            "ip2location" => Ok(Self::Ip2Location),
            "ip2proxy" => Ok(Self::Ip2Proxy),
            "isp" => Ok(Self::Isp),
            "raw" => Ok(Self::Raw),
            _ => Err(InvalidLookupType),
        }
    }
}

/// A loaded database file, one variant per file format.
///
/// Matched once per request and not once per address, see `write_results`.
#[derive(Debug)]
pub enum Engine {
    Mmdb(MmdbEngine),
    Ip2Location(Ip2LocationEngine),
}

impl Engine {
    /// Reads the whole file into memory, call it on a blocking thread.
    ///
    /// The extension of the file decides which engine reads it.
    pub fn open(path: &Path) -> Result<Self, BoxError> {
        match path.extension() {
            Some(ext) if ext.eq_ignore_ascii_case(MMDB_EXT) => {
                Ok(Self::Mmdb(MmdbEngine::open(path)?))
            }
            Some(ext) if ext.eq_ignore_ascii_case(BIN_EXT) => {
                Ok(Self::Ip2Location(Ip2LocationEngine::open(path)?))
            }
            _ => Err(format!(
                "Unsupported database file {}: its extension is neither .{MMDB_EXT} nor \
                 .{BIN_EXT}",
                path.display()
            )
            .into()),
        }
    }

    pub fn build_epoch(&self) -> u64 {
        match self {
            Self::Mmdb(engine) => engine.build_epoch(),
            Self::Ip2Location(engine) => engine.build_epoch(),
        }
    }

    /// The file format, the extension of the database file: `mmdb` or `bin`
    pub fn format(&self) -> &'static str {
        match self {
            Self::Mmdb(_) => MMDB_EXT,
            Self::Ip2Location(_) => BIN_EXT,
        }
    }

    /// Writes `{"<ip>": <record or null>, ...}` for the whole batch, in the order of `ips`.
    ///
    /// Duplicate addresses are written once. Special addresses (private, loopback, ...) are never
    /// looked up and are written as `null`, just like addresses that are not in the database,
    /// records without any data for the lookup type (e.g. an `isp` lookup on a City database) and
    /// records of more than `MAX_RECORD_BYTES`.
    pub fn write_results(&self, lookup_type: LookupType, ips: &[IpAddr], out: &mut Vec<u8>) {
        match self {
            Self::Mmdb(engine) => engine.write_results(lookup_type, ips, out),
            Self::Ip2Location(engine) => engine.write_results(lookup_type, ips, out),
        }
    }
}

/// Shared by every engine: keys, commas, duplicates, special addresses, `{}` -> `null` and the
/// limit on the size of a record.
///
/// `record` writes the record of one address and returns false if there is none.
#[inline]
fn write_map(
    ips: &[IpAddr],
    out: &mut Vec<u8>,
    mut record: impl FnMut(IpAddr, &mut Vec<u8>) -> bool,
) {
    out.push(b'{');
    let mut first = true;
    let mut seen = Seen::default();

    for (index, &ip) in ips.iter().enumerate() {
        if seen.is_duplicate(ips, index) {
            continue;
        }

        if !first {
            out.push(b',');
        }
        first = false;

        write_key(ip, out);

        let start = out.len();

        // A record of another type serializes to `{}`
        if ip.is_special_ip()
            || !record(ip, out)
            || out[start..] == *b"{}"
            || out.len() - start > MAX_RECORD_BYTES
        {
            out.truncate(start);
            out.extend_from_slice(b"null");
        } else {
            debug_assert!(
                out.len() > start,
                "`record` returned true without writing a record"
            );
        }
    }

    out.push(b'}');
}

/// Finds the addresses that a request repeats, without allocating.
///
/// A small set of hashes of the addresses so far. Only an address whose hash is in the set is
/// compared with the earlier addresses, which is rare among the few addresses of a request.
/// Comparing every address with all earlier ones is quadratic: 1225 comparisons for 50 addresses,
/// a fifth of the time of a request whose addresses are not in the database.
#[derive(Default)]
struct Seen {
    hashes: [u64; 4],
}

impl Seen {
    /// Whether `ips[index]` is one of `ips[..index]`. To be called once per index, in order.
    #[inline]
    fn is_duplicate(&mut self, ips: &[IpAddr], index: usize) -> bool {
        let ip = ips[index];
        let bits = match ip {
            IpAddr::V4(ip) => u64::from(ip.to_bits()),
            IpAddr::V6(ip) => {
                let bits = ip.to_bits();
                (bits ^ (bits >> 64)) as u64
            }
        };
        // Fibonacci hashing: the highest 8 bits of the product pick one of the 256 bits of the set
        let hash = bits.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 56;
        let word = &mut self.hashes[(hash >> 6) as usize];
        let bit = 1 << (hash & 63);

        // An IPv4 address and its IPv4-mapped IPv6 form are two addresses, as they are two keys
        if *word & bit != 0 && ips[..index].contains(&ip) {
            return true;
        }

        *word |= bit;
        false
    }
}

/// Writes `"<ip>":` with the address as `Display` writes it.
///
/// IPv4 addresses are written by hand: `write!` goes through `core::fmt` once per octet and dot,
/// which took two thirds of the time of an address that is not in the database.
#[inline]
fn write_key(ip: IpAddr, out: &mut Vec<u8>) {
    let IpAddr::V4(ip) = ip else {
        write!(out, "\"{ip}\":").expect("writing to a Vec cannot fail");
        return;
    };

    // `"255.255.255.255":`
    let mut key = [b'"'; 18];
    let mut len = 1;

    for (index, octet) in ip.octets().into_iter().enumerate() {
        if index > 0 {
            key[len] = b'.';
            len += 1;
        }
        if octet >= 100 {
            key[len] = b'0' + octet / 100;
            len += 1;
        }
        if octet >= 10 {
            key[len] = b'0' + octet / 10 % 10;
            len += 1;
        }
        key[len] = b'0' + octet % 10;
        len += 1;
    }

    key[len] = b'"';
    key[len + 1] = b':';
    out.extend_from_slice(&key[..len + 2]);
}

#[cfg(test)]
mod tests {
    use super::{MAX_RECORD_BYTES, write_key, write_map};
    use crate::network_utils::SpecialIPCheck;
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

    /// The results of `ips` when every address has the record `1`
    fn results(ips: &[IpAddr]) -> String {
        let mut out = Vec::new();

        write_map(ips, &mut out, |_, out| {
            out.push(b'1');
            true
        });

        String::from_utf8(out).unwrap()
    }

    fn results_of(ips: &[&str]) -> String {
        let ips: Vec<IpAddr> = ips.iter().map(|ip| ip.parse().unwrap()).collect();

        results(&ips)
    }

    /// What `write_map` has to write: the first of equal addresses, in the order of the request,
    /// and `null` for the special ones
    fn expected_results(ips: &[IpAddr]) -> String {
        let mut unique: Vec<IpAddr> = Vec::new();

        for ip in ips {
            if !unique.contains(ip) {
                unique.push(*ip);
            }
        }

        let entries: Vec<String> = unique
            .iter()
            .map(|ip| format!("\"{ip}\":{}", if ip.is_special_ip() { "null" } else { "1" }))
            .collect();

        format!("{{{}}}", entries.join(","))
    }

    #[test]
    fn test_duplicates_are_written_once_at_their_first_position() {
        for (ips, expected) in [
            (vec!["4.0.0.1", "4.0.0.1"], r#"{"4.0.0.1":1}"#),
            (
                vec!["4.0.0.1", "4.0.0.1", "4.0.0.2", "4.0.0.3"],
                r#"{"4.0.0.1":1,"4.0.0.2":1,"4.0.0.3":1}"#,
            ),
            (
                vec!["4.0.0.1", "4.0.0.2", "4.0.0.3", "4.0.0.3"],
                r#"{"4.0.0.1":1,"4.0.0.2":1,"4.0.0.3":1}"#,
            ),
            (
                vec!["4.0.0.1", "4.0.0.2", "4.0.0.3", "4.0.0.1"],
                r#"{"4.0.0.1":1,"4.0.0.2":1,"4.0.0.3":1}"#,
            ),
            (
                vec!["4.0.0.3", "4.0.0.2", "4.0.0.3", "4.0.0.1", "4.0.0.2"],
                r#"{"4.0.0.3":1,"4.0.0.2":1,"4.0.0.1":1}"#,
            ),
            (
                vec!["2001:218::1", "4.0.0.1", "2001:218:0:0::1", "2001:218::2"],
                r#"{"2001:218::1":1,"4.0.0.1":1,"2001:218::2":1}"#,
            ),
            (vec!["4.0.0.1"; 50], r#"{"4.0.0.1":1}"#),
        ] {
            assert_eq!(results_of(&ips), expected, "{ips:?}");
        }
    }

    #[test]
    fn test_ipv4_and_its_ipv4_mapped_form_are_two_addresses() {
        assert_eq!(
            results_of(&[
                "4.0.0.1",
                "::ffff:4.0.0.1",
                "::ffff:400:1",
                "4.0.0.1",
                "::4.0.0.1",
            ]),
            r#"{"4.0.0.1":1,"::ffff:4.0.0.1":1,"::400:1":1}"#
        );
    }

    /// Against a comparison of every address with all earlier ones, also with far more addresses
    /// than a request may have and with addresses that share a hash
    #[test]
    fn test_duplicates_are_found_like_by_a_linear_scan() {
        let mut seed = 0x9E37_79B9_7F4A_7C15_u64;
        let mut random = move || {
            // xorshift64
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };

        for (count, pool_size) in [
            (0, 1),
            (1, 1),
            (2, 1),
            (10, 4),
            (50, 20),
            (50, 60),
            (50, 5000),
            (64, 40),
            (300, 100),
            (1000, 5000),
        ] {
            for _ in 0..20 {
                let pool: Vec<IpAddr> = (0..pool_size)
                    .map(|_| {
                        let bits = random();

                        match bits % 3 {
                            0 => IpAddr::V4(Ipv4Addr::from_bits((bits >> 8) as u32)),
                            1 => {
                                IpAddr::V6(Ipv4Addr::from_bits((bits >> 8) as u32).to_ipv6_mapped())
                            }
                            _ => IpAddr::V6(Ipv6Addr::from_bits(
                                u128::from(bits) << 64 | u128::from(random()),
                            )),
                        }
                    })
                    .collect();
                let ips: Vec<IpAddr> = (0..count)
                    .map(|_| pool[(random() % pool_size) as usize])
                    .collect();

                assert_eq!(results(&ips), expected_results(&ips), "{ips:?}");
            }
        }
    }

    #[test]
    fn test_keys_are_written_like_display() {
        let mut ips: Vec<IpAddr> = Vec::new();

        // Every value of an octet at every position, next to octets of one, two and three digits
        for octet in 0..=u8::MAX {
            for others in [0, 7, 42, 255] {
                for position in 0..4 {
                    let mut octets = [others; 4];
                    octets[position] = octet;
                    ips.push(IpAddr::V4(Ipv4Addr::from(octets)));
                }
            }
        }

        for ip in ["::", "::1", "2001:218::1", "::ffff:214.78.120.1", "fe80::1"] {
            ips.push(ip.parse().unwrap());
        }

        for ip in ips {
            let mut key = b"{".to_vec();
            write_key(ip, &mut key);

            assert_eq!(String::from_utf8(key).unwrap(), format!("{{\"{ip}\":"));
        }
    }

    /// The results of `ips`, where `record` gives up half-way through the record of `failing`
    fn results_with_failing_records(ips: &[&str], failing: &[&str]) -> String {
        let failing: Vec<IpAddr> = failing.iter().map(|ip| ip.parse().unwrap()).collect();
        let ips: Vec<IpAddr> = ips.iter().map(|ip| ip.parse().unwrap()).collect();
        let mut out = Vec::new();

        write_map(&ips, &mut out, |ip, out| {
            if failing.contains(&ip) {
                out.extend_from_slice(b"{\"a\":[1,");
                return false;
            }

            out.extend_from_slice(b"{\"a\":1}");
            true
        });

        String::from_utf8(out).unwrap()
    }

    #[test]
    fn test_partial_record_is_replaced_by_null() {
        const IPS: [&str; 3] = ["1.0.0.1", "1.0.0.2", "2001:218::1"];

        for (failing, expected) in [
            (
                vec!["1.0.0.1"],
                r#"{"1.0.0.1":null,"1.0.0.2":{"a":1},"2001:218::1":{"a":1}}"#,
            ),
            (
                vec!["1.0.0.2"],
                r#"{"1.0.0.1":{"a":1},"1.0.0.2":null,"2001:218::1":{"a":1}}"#,
            ),
            (
                vec!["2001:218::1"],
                r#"{"1.0.0.1":{"a":1},"1.0.0.2":{"a":1},"2001:218::1":null}"#,
            ),
            (
                IPS.to_vec(),
                r#"{"1.0.0.1":null,"1.0.0.2":null,"2001:218::1":null}"#,
            ),
        ] {
            let results = results_with_failing_records(&IPS, &failing);

            assert_eq!(results, expected, "{failing:?}");
            serde_json::from_str::<serde_json::Value>(&results).unwrap();
        }

        assert_eq!(
            results_with_failing_records(&["1.0.0.1"], &["1.0.0.1"]),
            r#"{"1.0.0.1":null}"#
        );
    }

    #[test]
    fn test_record_over_the_size_limit_is_replaced_by_null() {
        let ips: Vec<IpAddr> = ["1.0.0.1", "1.0.0.2", "1.0.0.3"]
            .iter()
            .map(|ip| ip.parse().unwrap())
            .collect();

        // The record of the second address has `len` bytes
        let results = |len: usize| {
            let mut out = Vec::new();

            write_map(&ips, &mut out, |ip, out| {
                if ip == ips[1] {
                    out.resize(out.len() + len, b'7');
                } else {
                    out.extend_from_slice(b"{\"a\":1}");
                }

                true
            });

            String::from_utf8(out).unwrap()
        };

        assert_eq!(
            results(MAX_RECORD_BYTES),
            format!(
                r#"{{"1.0.0.1":{{"a":1}},"1.0.0.2":{},"1.0.0.3":{{"a":1}}}}"#,
                "7".repeat(MAX_RECORD_BYTES)
            )
        );

        for len in [MAX_RECORD_BYTES + 1, 10 * MAX_RECORD_BYTES] {
            assert_eq!(
                results(len),
                r#"{"1.0.0.1":{"a":1},"1.0.0.2":null,"1.0.0.3":{"a":1}}"#
            );
        }
    }
}
