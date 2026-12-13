mod mmdb;

pub use mmdb::MmdbEngine;

use crate::{BoxError, network_utils::SpecialIPCheck};
use std::{error::Error, fmt, io::Write, net::IpAddr, path::Path, str::FromStr};

pub(crate) const MMDB_EXT: &str = "mmdb";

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
    Isp,
    /// The record as it is stored in the database, whatever its layout
    Raw,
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
            _ => Err(format!(
                "Unsupported database file {}: its extension is not .{MMDB_EXT}",
                path.display()
            )
            .into()),
        }
    }

    pub fn build_epoch(&self) -> u64 {
        match self {
            Self::Mmdb(engine) => engine.build_epoch(),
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

    for (index, &ip) in ips.iter().enumerate() {
        // A request has few addresses, so a linear scan beats hashing
        if ips[..index].contains(&ip) {
            continue;
        }

        if !first {
            out.push(b',');
        }
        first = false;

        write!(out, "\"{ip}\":").expect("writing to a Vec cannot fail");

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

#[cfg(test)]
mod tests {
    use super::{MAX_RECORD_BYTES, write_map};
    use std::net::IpAddr;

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
