//! Which columns the rows of a package have.
//!
//! IP2Location publishes no specification of the BIN format. The position tables below are the
//! ones of its Go libraries, `ip2location.go` of github.com/ip2location/ip2location-go and
//! `ip2proxy.go` of github.com/ip2location/ip2proxy-go. A table has one entry per package type,
//! type 0 does not exist: the position of the column in a row, counted from 1, or 0 if the
//! package does not have the column. Position 1 is the first address of the row.
//!
//! Both libraries are under the MIT licence, and the tables are a part of them. The first
//! copyright line is the one of ip2location-go, the second the one of ip2proxy-go:
//!
//! ```text
//! MIT License
//!
//! Copyright (c) 2023-2026 IP2Location.com
//! Copyright (c) 2018-2026 IP2Location.com
//!
//! Permission is hereby granted, free of charge, to any person obtaining a copy
//! of this software and associated documentation files (the "Software"), to deal
//! in the Software without restriction, including without limitation the rights
//! to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
//! copies of the Software, and to permit persons to whom the Software is
//! furnished to do so, subject to the following conditions:
//!
//! The above copyright notice and this permission notice shall be included in all
//! copies or substantial portions of the Software.
//!
//! THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
//! IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
//! FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
//! AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
//! LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
//! OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
//! SOFTWARE.
//! ```

/// A JSON key as it is written: with its quotes and its colon
macro_rules! key {
    ($name:literal) => {
        concat!("\"", $name, "\":")
    };
}

/// How the four bytes of a column are read and written
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    /// A pointer to the country code, whose name is stored three bytes further
    Country,
    /// A pointer to a string
    Text,
    /// A 32 bit float in the column itself
    Float,
    /// A pointer to a string that holds a number
    NumberText,
    /// `Text`, and what `is_proxy` is derived from
    ProxyType,
}

pub(super) struct ColumnDef {
    /// The JSON key, see `key!`
    pub key: &'static str,
    pub kind: Kind,
    pub positions: &'static [u8],
}

/// The key of the country name, which has no column of its own
pub(super) const COUNTRY_NAME_KEY: &str = key!("country_name");

/// Derived from the country code and the proxy type, the way the official library does it
pub(super) const IS_PROXY_KEY: &str = key!("is_proxy");

const fn column(key: &'static str, kind: Kind, positions: &'static [u8]) -> ColumnDef {
    ColumnDef {
        key,
        kind,
        positions,
    }
}

/// `DB1` to `DB26`, in the order in which a record is written
#[rustfmt::skip]
pub(super) const IP2LOCATION: [ColumnDef; 27] = [
    column(key!("country_code"), Kind::Country, &[0, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2]),
    column(key!("region_name"), Kind::Text, &[0, 0, 0, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3]),
    column(key!("city_name"), Kind::Text, &[0, 0, 0, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4]),
    column(key!("isp"), Kind::Text, &[0, 0, 3, 0, 5, 0, 7, 5, 7, 0, 8, 0, 9, 0, 9, 0, 9, 0, 9, 7, 9, 0, 9, 7, 9, 9, 9]),
    column(key!("latitude"), Kind::Float, &[0, 0, 0, 0, 0, 5, 5, 0, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5]),
    column(key!("longitude"), Kind::Float, &[0, 0, 0, 0, 0, 6, 6, 0, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6]),
    column(key!("domain"), Kind::Text, &[0, 0, 0, 0, 0, 0, 0, 6, 8, 0, 9, 0, 10, 0, 10, 0, 10, 0, 10, 8, 10, 0, 10, 8, 10, 10, 10]),
    column(key!("zip_code"), Kind::Text, &[0, 0, 0, 0, 0, 0, 0, 0, 0, 7, 7, 7, 7, 0, 7, 7, 7, 0, 7, 0, 7, 7, 7, 0, 7, 7, 7]),
    column(key!("time_zone"), Kind::Text, &[0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 8, 8, 7, 8, 8, 8, 7, 8, 0, 8, 8, 8, 0, 8, 8, 8]),
    column(key!("net_speed"), Kind::Text, &[0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 8, 11, 0, 11, 8, 11, 0, 11, 0, 11, 0, 11, 11, 11]),
    column(key!("idd_code"), Kind::Text, &[0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 9, 12, 0, 12, 0, 12, 9, 12, 0, 12, 12, 12]),
    column(key!("area_code"), Kind::Text, &[0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 10, 13, 0, 13, 0, 13, 10, 13, 0, 13, 13, 13]),
    column(key!("weather_station_code"), Kind::Text, &[0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 9, 14, 0, 14, 0, 14, 0, 14, 14, 14]),
    column(key!("weather_station_name"), Kind::Text, &[0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 10, 15, 0, 15, 0, 15, 0, 15, 15, 15]),
    column(key!("mcc"), Kind::Text, &[0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 9, 16, 0, 16, 9, 16, 16, 16]),
    column(key!("mnc"), Kind::Text, &[0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 10, 17, 0, 17, 10, 17, 17, 17]),
    column(key!("mobile_brand"), Kind::Text, &[0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 11, 18, 0, 18, 11, 18, 18, 18]),
    column(key!("elevation"), Kind::NumberText, &[0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 11, 19, 0, 19, 19, 19]),
    column(key!("usage_type"), Kind::Text, &[0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 12, 20, 20, 20]),
    column(key!("address_type"), Kind::Text, &[0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 21, 21]),
    column(key!("category"), Kind::Text, &[0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 22, 22]),
    column(key!("district"), Kind::Text, &[0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 23]),
    column(key!("asn"), Kind::Text, &[0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 24]),
    column(key!("as"), Kind::Text, &[0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 25]),
    column(key!("as_domain"), Kind::Text, &[0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 26]),
    column(key!("as_usage_type"), Kind::Text, &[0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 27]),
    column(key!("as_cidr"), Kind::Text, &[0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 28]),
];

/// `PX1` to `PX12`, in the order in which a record is written
#[rustfmt::skip]
pub(super) const IP2PROXY: [ColumnDef; 13] = [
    column(key!("country_code"), Kind::Country, &[0, 2, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3]),
    column(key!("region_name"), Kind::Text, &[0, 0, 0, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4]),
    column(key!("city_name"), Kind::Text, &[0, 0, 0, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5]),
    column(key!("isp"), Kind::Text, &[0, 0, 0, 0, 6, 6, 6, 6, 6, 6, 6, 6, 6]),
    column(key!("proxy_type"), Kind::ProxyType, &[0, 0, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2]),
    column(key!("domain"), Kind::Text, &[0, 0, 0, 0, 0, 7, 7, 7, 7, 7, 7, 7, 7]),
    column(key!("usage_type"), Kind::Text, &[0, 0, 0, 0, 0, 0, 8, 8, 8, 8, 8, 8, 8]),
    column(key!("asn"), Kind::Text, &[0, 0, 0, 0, 0, 0, 0, 9, 9, 9, 9, 9, 9]),
    column(key!("as"), Kind::Text, &[0, 0, 0, 0, 0, 0, 0, 10, 10, 10, 10, 10, 10]),
    column(key!("last_seen"), Kind::Text, &[0, 0, 0, 0, 0, 0, 0, 0, 11, 11, 11, 11, 11]),
    column(key!("threat"), Kind::Text, &[0, 0, 0, 0, 0, 0, 0, 0, 0, 12, 12, 12, 12]),
    column(key!("provider"), Kind::Text, &[0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 13, 13]),
    column(key!("fraud_score"), Kind::Text, &[0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 14]),
];

#[cfg(test)]
mod tests {
    use super::{ColumnDef, IP2LOCATION, IP2PROXY, Kind};

    /// Every package type has the columns 2 to n without a gap, each of them once
    #[test]
    fn test_positions_of_a_package_type_are_contiguous() {
        for (defs, types) in [(&IP2LOCATION[..], 26), (&IP2PROXY[..], 12)] {
            for def in defs {
                assert_eq!(def.positions.len(), types + 1, "{}", def.key);
                assert_eq!(def.positions[0], 0, "{}", def.key);
            }

            for package_type in 1..=types {
                let mut positions: Vec<u8> = defs
                    .iter()
                    .map(|def| def.positions[package_type])
                    .filter(|position| *position != 0)
                    .collect();
                positions.sort_unstable();
                let expected: Vec<u8> = (2..).take(positions.len()).collect();

                assert!(!positions.is_empty(), "{package_type}");
                assert_eq!(positions, expected, "{package_type}");
            }
        }
    }

    #[test]
    fn test_keys_are_unique_json_keys() {
        for defs in [&IP2LOCATION[..], &IP2PROXY[..]] {
            let mut keys: Vec<&str> = defs.iter().map(|def: &ColumnDef| def.key).collect();

            for key in &keys {
                let name: String = serde_json::from_str(key.strip_suffix(':').unwrap()).unwrap();

                assert!(
                    name.bytes()
                        .all(|byte| byte.is_ascii_lowercase() || byte == b'_'),
                    "{name}"
                );
            }

            keys.sort_unstable();
            keys.dedup();

            assert_eq!(keys.len(), defs.len());
            // The country name is written next to the code
            assert_eq!(
                defs.iter()
                    .filter(|def| def.kind == Kind::Country)
                    .map(|def| def.key)
                    .collect::<Vec<_>>(),
                ["\"country_code\":"]
            );
        }
    }
}
