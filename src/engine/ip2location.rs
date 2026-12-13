mod columns;

use super::{LookupType, write_map};
use crate::{BoxError, network_utils::SpecialIPCheck};
use columns::{COUNTRY_NAME_KEY, ColumnDef, IS_PROXY_KEY, Kind};
use std::{
    fmt,
    net::{IpAddr, Ipv4Addr},
    path::Path,
};

/// The header is all that is read before the first check
const HEADER_LEN: usize = 64;

/// An index has an entry for every value of the first 16 bits of an address: the first and the
/// last row that such an address can be in, four bytes each
const INDEX_ENTRIES: u64 = 1 << 16;
const INDEX_ENTRY_LEN: usize = 8;

/// A column is four bytes wide, except for the address that a row starts with
const COLUMN_LEN: usize = 4;
const IPV4_LEN: usize = 4;
const IPV6_LEN: usize = 16;

/// What a BIN file holds, the product code of its header
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Product {
    /// Geolocation, the packages `DB1` to `DB26`
    Ip2Location,
    /// Proxy detection, the packages `PX1` to `PX12`
    Ip2Proxy,
}

impl Product {
    fn name(self) -> &'static str {
        match self {
            Self::Ip2Location => "IP2Location",
            Self::Ip2Proxy => "IP2Proxy",
        }
    }

    fn package_prefix(self) -> &'static str {
        match self {
            Self::Ip2Location => "DB",
            Self::Ip2Proxy => "PX",
        }
    }
}

/// IP2Location's BIN files, of the products IP2Location and IP2Proxy.
///
/// The format has no specification. What is known of it comes from IP2Location's own Go
/// libraries, see `columns`: a header, then tables of fixed-width rows sorted by the first
/// address of their range, one for IPv4 and optionally one for IPv6, each with an optional
/// index, then the strings that the rows point to. Numbers are little-endian.
///
/// The file is not trusted. Its header is checked when it is loaded, and every read of a lookup
/// is checked against the end of the file, so a lookup in a damaged file finds no record or a
/// wrong one, and never panics.
pub struct Ip2LocationEngine {
    data: Vec<u8>,
    product: Product,
    package_type: u8,
    build_epoch: u64,
    ipv4: Table,
    ipv6: Option<Table>,
    /// The columns that the package has, in the order in which they are written
    columns: Vec<Column>,
}

/// A column of the package, resolved from the tables in `columns`
#[derive(Debug)]
struct Column {
    key: &'static str,
    kind: Kind,
    /// Where it starts in a row, behind the address of the row
    offset: usize,
}

/// The rows of one address family
#[derive(Debug)]
struct Table {
    /// Where the first row starts in the file
    start: usize,
    /// The last row only ends the range of the one before it
    rows: usize,
    row_len: usize,
    address_len: usize,
    /// Where the index starts in the file, older files have none
    index: Option<usize>,
}

impl Ip2LocationEngine {
    /// Reads the whole file into memory
    pub fn open(path: &Path) -> Result<Self, BoxError> {
        Self::load(std::fs::read(path)?)
    }

    /// Checks the header of `data`, the content of a BIN file
    pub fn load(data: Vec<u8>) -> Result<Self, BoxError> {
        let header = data
            .first_chunk::<HEADER_LEN>()
            .ok_or_else(|| invalid("it is shorter than its header"))?;
        let u32_at = |offset: usize| {
            u32::from_le_bytes([
                header[offset],
                header[offset + 1],
                header[offset + 2],
                header[offset + 3],
            ])
        };

        let (product, defs): (Product, &[ColumnDef]) = match header[29] {
            1 => (Product::Ip2Location, &columns::IP2LOCATION),
            2 => (Product::Ip2Proxy, &columns::IP2PROXY),
            // Such a file does not say which of the two products it is
            0 => {
                return Err(invalid(
                    "it has no product code: files that were built before 2021 have none and \
                     are not supported",
                ));
            }
            code => return Err(invalid(format!("unknown product code {code}"))),
        };

        let package_type = header[0];
        let columns: Vec<Column> = defs
            .iter()
            .filter_map(|def| {
                let position = usize::from(*def.positions.get(usize::from(package_type))?);

                // Position 1 is the address of the row
                Some(Column {
                    key: def.key,
                    kind: def.kind,
                    offset: COLUMN_LEN * position.checked_sub(2)?,
                })
            })
            .collect();

        // The last column of the package, counted like the columns of the header: with the
        // address of the row
        let Some(needed_columns) = columns
            .iter()
            .map(|column| column.offset / COLUMN_LEN + 2)
            .max()
        else {
            let prefix = product.package_prefix();
            let known = defs.iter().map(|def| def.positions.len()).max();
            let known = known.unwrap_or_default().saturating_sub(1);

            return Err(invalid(format!(
                "unsupported package type {package_type} of the product {}, only the types 1 \
                 to {known} ({prefix}1 to {prefix}{known}) are known",
                product.name()
            )));
        };

        // A row is as wide as the header says, as in the official libraries. The tables only say
        // where the columns of a package are, so columns that a newer file has behind them are
        // not read, and a row that is too narrow for its package is refused.
        let column_count = usize::from(header[1]);

        if column_count < needed_columns {
            return Err(invalid(format!(
                "a row has {column_count} columns, {}{package_type} has {needed_columns}",
                product.package_prefix()
            )));
        }

        let build_epoch = build_epoch(header[2], header[3], header[4]).ok_or_else(|| {
            invalid(format!(
                "its build date {}-{:02}-{:02} is no date",
                2000 + u16::from(header[2]),
                header[3],
                header[4]
            ))
        })?;

        // Only a shorter file is refused: that is a file that was cut off
        let declared_len = u64::from(u32_at(31));

        if (data.len() as u64) < declared_len {
            return Err(invalid(format!(
                "it has {} bytes of the {declared_len} that its header declares",
                data.len()
            )));
        }

        let payload_len = COLUMN_LEN * (column_count - 1);
        let ipv4 = Table::new(
            data.len(),
            u32_at(5),
            u32_at(9),
            u32_at(21),
            IPV4_LEN,
            payload_len,
        )?;

        // A file without IPv6 rows has placeholders in the other IPv6 fields
        let ipv6 = match u32_at(13) {
            0 => None,
            rows => Some(Table::new(
                data.len(),
                rows,
                u32_at(17),
                u32_at(25),
                IPV6_LEN,
                payload_len,
            )?),
        };

        Ok(Self {
            data,
            product,
            package_type,
            build_epoch,
            ipv4,
            ipv6,
            columns,
        })
    }

    /// Midnight UTC of the build date in the header
    pub fn build_epoch(&self) -> u64 {
        self.build_epoch
    }

    pub fn product(&self) -> Product {
        self.product
    }

    /// `raw` and the lookup type of the product give the same record. Any other lookup type has
    /// no data in this file.
    ///
    /// An IPv6 address that is looked up as an IPv4 address has no record if that address is a
    /// special one. `write_map` only knows that of an IPv4-mapped address.
    pub fn write_results(&self, lookup_type: LookupType, ips: &[IpAddr], out: &mut Vec<u8>) {
        let has_data = match lookup_type {
            LookupType::Raw => true,
            LookupType::Ip2Location => self.product == Product::Ip2Location,
            LookupType::Ip2Proxy => self.product == Product::Ip2Proxy,
            _ => false,
        };

        write_map(ips, out, |ip, out| {
            let is_special =
                embedded_ipv4(ip).is_some_and(|ipv4| Ipv4Addr::from(ipv4).is_special_ip());

            has_data && !is_special && self.write_record(ip, out)
        });
    }

    /// Writes the record of `ip` as a JSON object and returns false if there is none, in which
    /// case a part of a record may have been written.
    ///
    /// Without the rules of `write_results`: a special address is looked up like any other.
    pub fn write_record(&self, ip: IpAddr, out: &mut Vec<u8>) -> bool {
        self.row(ip)
            .and_then(|row| self.write_row(row, out))
            .is_some()
    }

    /// The columns of the row that `ip` is in
    fn row(&self, ip: IpAddr) -> Option<&[u8]> {
        let (table, address) = match embedded_ipv4(ip) {
            Some(ipv4) => (&self.ipv4, u128::from(ipv4)),
            None => match ip {
                IpAddr::V4(ip) => (&self.ipv4, u128::from(u32::from(ip))),
                IpAddr::V6(ip) => (self.ipv6.as_ref()?, u128::from(ip)),
            },
        };

        table.find(&self.data, address)
    }

    fn write_row(&self, row: &[u8], out: &mut Vec<u8>) -> Option<()> {
        // `is_proxy` as the official library derives it: 0 for a range without a country or
        // without a proxy type, 2 for a data center, a search engine or an AI crawler, else 1
        let mut is_proxy = 1;

        out.push(b'{');

        for (index, column) in self.columns.iter().enumerate() {
            if index > 0 {
                out.push(b',');
            }
            out.extend_from_slice(column.key.as_bytes());

            let value = *row.get(column.offset..)?.first_chunk::<COLUMN_LEN>()?;
            let pointer = usize::try_from(u32::from_le_bytes(value)).ok()?;

            match column.kind {
                Kind::Float => write_json(out, f32::from_le_bytes(value))?,
                Kind::Text => write_text(out, self.text(pointer)?)?,
                Kind::NumberText => write_number(out, self.text(pointer)?)?,
                Kind::Country => {
                    let code = self.text(pointer)?;

                    if code == b"-" {
                        is_proxy = 0;
                    }

                    write_text(out, code)?;
                    out.push(b',');
                    out.extend_from_slice(COUNTRY_NAME_KEY.as_bytes());
                    write_text(out, self.text(pointer.checked_add(3)?)?)?;
                }
                Kind::ProxyType => {
                    let proxy_type = self.text(pointer)?;

                    match proxy_type {
                        b"-" => is_proxy = 0,
                        b"DCH" | b"SES" | b"AIC" if is_proxy != 0 => is_proxy = 2,
                        _ => {}
                    }

                    write_text(out, proxy_type)?;
                }
            }
        }

        if self.product == Product::Ip2Proxy {
            out.push(b',');
            out.extend_from_slice(IS_PROXY_KEY.as_bytes());
            out.push(b'0' + is_proxy);
        }

        out.push(b'}');

        Some(())
    }

    /// The string at `pointer`, an offset in the file: its length in one byte, then its bytes
    fn text(&self, pointer: usize) -> Option<&[u8]> {
        let (&len, text) = self.data.get(pointer..)?.split_first()?;

        text.get(..usize::from(len))
    }
}

impl fmt::Debug for Ip2LocationEngine {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Not the file
        f.debug_struct("Ip2LocationEngine")
            .field("len", &self.data.len())
            .field("product", &self.product)
            .field("package_type", &self.package_type)
            .field("build_epoch", &self.build_epoch)
            .field("ipv4", &self.ipv4)
            .field("ipv6", &self.ipv6)
            .field("columns", &self.columns)
            .finish()
    }
}

impl Table {
    /// Checks that the rows and the index of a table are in a file of `file_len` bytes.
    ///
    /// `rows`, `start` and `index` are as the header has them: the places count from 1, and a
    /// file without an index has a zero for it.
    fn new(
        file_len: usize,
        rows: u32,
        start: u32,
        index: u32,
        address_len: usize,
        payload_len: usize,
    ) -> Result<Self, BoxError> {
        let family = if address_len == IPV4_LEN {
            "IPv4"
        } else {
            "IPv6"
        };
        let file_len = file_len as u64;
        let row_len = address_len + payload_len;

        // The offset of a part that lies behind the header and ends within the file
        let part = |name: &str, place: u32, len: u64| {
            u64::from(place)
                .checked_sub(1)
                .filter(|offset| *offset >= HEADER_LEN as u64)
                .filter(|offset| offset.checked_add(len).is_some_and(|end| end <= file_len))
                .and_then(|offset| usize::try_from(offset).ok())
                .ok_or_else(|| {
                    invalid(format!(
                        "its {family} {name} of {len} bytes at byte {place} is not within the \
                         {file_len} bytes of the file"
                    ))
                })
        };

        // A row ends where the next one starts, so one row has no range
        if rows < 2 {
            return Err(invalid(format!("it has {rows} {family} rows")));
        }

        let start = part("rows", start, u64::from(rows) * row_len as u64)?;
        let index = match index {
            0 => None,
            index => Some(part(
                "index",
                index,
                INDEX_ENTRIES * INDEX_ENTRY_LEN as u64,
            )?),
        };

        Ok(Self {
            start,
            rows: usize::try_from(rows).map_err(|_| invalid("it has too many rows"))?,
            row_len,
            address_len,
            index,
        })
    }

    /// The address that the range of `row` starts with
    fn first_address(&self, data: &[u8], row: usize) -> Option<u128> {
        let row = data.get(self.start.checked_add(row.checked_mul(self.row_len)?)?..)?;

        Some(if self.address_len == IPV4_LEN {
            u128::from(u32::from_le_bytes(*row.first_chunk()?))
        } else {
            u128::from_le_bytes(*row.first_chunk()?)
        })
    }

    /// The columns of the row whose range `address` is in.
    ///
    /// The range of a row ends before the first address of the next row. The last row of a file
    /// starts at the last address of its family and only ends the range before it, which is why
    /// the last address is looked up as the one before it, as the official libraries do.
    fn find<'a>(&self, data: &'a [u8], address: u128) -> Option<&'a [u8]> {
        let address_bits = 8 * self.address_len;
        let address = address.min((u128::MAX >> (128 - address_bits)) - 1);
        let last = self.rows.checked_sub(2)?;

        let (first, last) = match self.index {
            Some(index) => {
                let prefix = usize::try_from(address >> (address_bits - 16)).ok()?;
                let entry = data.get(index.checked_add(INDEX_ENTRY_LEN * prefix)?..)?;
                let (low, high) = entry.first_chunk::<INDEX_ENTRY_LEN>()?.split_at(4);
                let low = u32::from_le_bytes(low.try_into().ok()?);
                let high = u32::from_le_bytes(high.try_into().ok()?);

                // An entry may say anything, the rows do not go further than this
                (
                    usize::try_from(low).ok()?,
                    usize::try_from(high).ok()?.min(last),
                )
            }
            None => (0, last),
        };

        // The first row of `low..high` that starts above the address
        let (mut low, mut high) = (first, last.checked_add(1)?);

        while low < high {
            let mid = low + (high - low) / 2;

            if self.first_address(data, mid)? <= address {
                low = mid + 1;
            } else {
                high = mid;
            }
        }

        let row = low.checked_sub(1).filter(|row| *row >= first)?;

        if address >= self.first_address(data, row + 1)? {
            return None;
        }

        let start = self.start.checked_add(row.checked_mul(self.row_len)?)?;

        data.get(start..start.checked_add(self.row_len)?)?
            .get(self.address_len..)
    }
}

/// The IPv4 address that an IPv6 address stands for. The official libraries look up
/// IPv4-mapped (`::ffff:0:0/96`), 6to4 (`2002::/16`) and Teredo (`2001::/32`) addresses in the
/// IPv4 rows.
fn embedded_ipv4(ip: IpAddr) -> Option<u32> {
    let IpAddr::V6(ip) = ip else {
        return None;
    };
    let address = u128::from(ip);

    if address >> 32 == 0xffff {
        Some(address as u32)
    } else if address >> 112 == 0x2002 {
        Some((address >> 80) as u32)
    } else if address >> 96 == 0x2001_0000 {
        // Teredo stores the address of the client with its bits inverted
        Some(!(address as u32))
    } else {
        None
    }
}

/// Midnight UTC of a date as the header stores it, with the year counted from 2000
fn build_epoch(year: u8, month: u8, day: u8) -> Option<u64> {
    let (year, month, day) = (2000 + u64::from(year), u64::from(month), u64::from(day));
    let is_leap_year =
        year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400));
    let days_in_month = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap_year => 29,
        2 => 28,
        _ => return None,
    };

    if day == 0 || day > days_in_month {
        return None;
    }

    // A date of the Gregorian calendar to days, after Howard Hinnant's `days_from_civil`.
    // The year starts in March here, so a leap day is the last day of a year.
    let year = if month <= 2 { year - 1 } else { year };
    let month_from_march = if month > 2 { month - 3 } else { month + 9 };
    let (era, year_of_era) = (year / 400, year % 400);
    let day_of_year = (153 * month_from_march + 2) / 5 + day - 1;
    let day_of_era = 365 * year_of_era + year_of_era / 4 - year_of_era / 100 + day_of_year;

    Some((era * 146_097 + day_of_era - 719_468) * 86_400)
}

fn invalid(reason: impl fmt::Display) -> BoxError {
    format!("Invalid IP2Location BIN file: {reason}").into()
}

fn write_json(out: &mut Vec<u8>, value: impl serde::Serialize) -> Option<()> {
    serde_json::to_writer(out, &value).ok()
}

/// A string as it is stored. A byte that is not UTF-8 becomes U+FFFD, so one damaged name does
/// not cost the record.
fn write_text(out: &mut Vec<u8>, text: &[u8]) -> Option<()> {
    write_json(out, String::from_utf8_lossy(text))
}

/// A number that is stored as text, written as the number that the official library reads from
/// it. Text that is no number is `null`.
fn write_number(out: &mut Vec<u8>, text: &[u8]) -> Option<()> {
    let number: Option<f32> = std::str::from_utf8(text)
        .ok()
        .and_then(|text| text.parse().ok());

    write_json(out, number)
}

#[cfg(test)]
mod tests {
    use super::{build_epoch, embedded_ipv4};
    use std::net::IpAddr;

    #[test]
    fn test_build_epoch() {
        for ((year, month, day), epoch) in [
            ((0, 1, 1), 946_684_800),
            ((0, 2, 29), 951_782_400),
            ((0, 3, 1), 951_868_800),
            ((20, 12, 28), 1_609_113_600),
            ((21, 5, 28), 1_622_160_000),
            ((23, 12, 31), 1_703_980_800),
            ((24, 1, 1), 1_704_067_200),
            ((24, 2, 29), 1_709_164_800),
            ((24, 3, 1), 1_709_251_200),
            ((25, 2, 28), 1_740_700_800),
            ((100, 2, 28), 4_107_456_000),
            ((100, 3, 1), 4_107_542_400),
            ((255, 12, 31), 9_025_171_200),
        ] {
            assert_eq!(build_epoch(year, month, day), Some(epoch), "{year}");
            assert_eq!(epoch % 86_400, 0);
        }

        for date in [
            (0, 0, 0),
            (24, 0, 1),
            (24, 13, 1),
            (24, 1, 0),
            (24, 1, 32),
            (24, 4, 31),
            (24, 2, 30),
            (25, 2, 29),
            // Not a leap year
            (100, 2, 29),
            (255, 255, 255),
        ] {
            assert_eq!(build_epoch(date.0, date.1, date.2), None, "{date:?}");
        }
    }

    #[test]
    fn test_embedded_ipv4() {
        for (ip, ipv4) in [
            ("::ffff:1.2.3.4", Some("1.2.3.4")),
            ("::ffff:0.0.0.0", Some("0.0.0.0")),
            ("::ffff:255.255.255.255", Some("255.255.255.255")),
            ("2002:0102:0304::", Some("1.2.3.4")),
            ("2002:0102:0304:ffff:ffff:ffff:ffff:ffff", Some("1.2.3.4")),
            ("2002::", Some("0.0.0.0")),
            ("2002:ffff:ffff::1", Some("255.255.255.255")),
            ("2001:0:4136:e378:8000:63bf:fefd:fcfb", Some("1.2.3.4")),
            ("2001::", Some("255.255.255.255")),
            ("2001:0:ffff:ffff:ffff:ffff:ffff:ffff", Some("0.0.0.0")),
            // Next to the three ranges
            ("::fffe:ffff:ffff", None),
            ("::1:0:0:0", None),
            ("::1.2.3.4", None),
            ("2001:1::", None),
            ("2001:db8::1", None),
            ("2003::", None),
            ("2001:ffff:ffff:ffff:ffff:ffff:ffff:ffff", None),
            ("::", None),
            ("ffff:ffff:ffff:ffff:ffff:ffff:ffff:ffff", None),
            ("1.2.3.4", None),
        ] {
            let ipv4 = ipv4.map(|ipv4| u32::from(ipv4.parse::<std::net::Ipv4Addr>().unwrap()));

            assert_eq!(embedded_ipv4(ip.parse::<IpAddr>().unwrap()), ipv4, "{ip}");
        }
    }
}
