#![allow(dead_code)]

use atlas_rs::config::{Ip2LocationConfig, MaxmindConfig, UrlConfig};
use atlas_rs::source::{Ip2LocationSource, MaxmindSource, Source, UrlSource};
use flate2::Compression;
use flate2::write::GzEncoder;
use std::io::Write;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

pub const CITY_VARIANT: &str = "GeoIP2-City-Test";
pub const ACCOUNT_ID: &str = "account";
pub const LICENSE_KEY: &str = "secret";

/// The build time of `city_mmdb()`, 2024-01-08
pub const CITY_BUILD_EPOCH: u32 = 1_704_728_164;
pub const IP2LOCATION_TOKEN: &str = "t0kenS3cret";

pub fn test_data_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests-data")
}

/// Copies `tests-data/<variant>_1` into a fresh temp dir so tests can mutate it.
pub fn temp_db_dir(variant: &str) -> TempDir {
    let dir = TempDir::new().unwrap();
    let src = test_data_dir().join(format!("{variant}_1"));
    let dst = dir.path().join(format!("{variant}_1"));
    std::fs::create_dir(&dst).unwrap();
    for entry in std::fs::read_dir(src).unwrap() {
        let entry = entry.unwrap();
        std::fs::copy(entry.path(), dst.join(entry.file_name())).unwrap();
    }
    dir
}

/// Builds `<dir_name>.tar.gz` containing `<dir_name>/<variant>.mmdb` with the given contents.
pub fn make_archive(dir_name: &str, variant: &str, mmdb: &[u8]) -> Vec<u8> {
    raw_archive(&[
        (&format!("{dir_name}/{variant}.mmdb"), mmdb),
        (&format!("{dir_name}/LICENSE.txt"), b"license"),
    ])
}

/// Builds a `.tar.gz` of regular files with the given raw (unvalidated) entry names.
pub fn raw_archive(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut builder = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::default()));

    for (name, contents) in entries {
        let mut header = tar::Header::new_gnu();
        let raw_name = &mut header.as_old_mut().name;
        raw_name[..name.len()].copy_from_slice(name.as_bytes());
        header.set_size(contents.len() as u64);
        header.set_mode(0o644);
        header.set_entry_type(tar::EntryType::Regular);
        header.set_cksum();
        builder.append(&header, *contents).unwrap();
    }

    builder.into_inner().unwrap().finish().unwrap()
}

/// Builds a tar archive of entries with the given raw (unvalidated) names and types. What is
/// given as the contents of a link is the name it points to.
pub fn tar_archive(entries: &[(&str, tar::EntryType, &[u8])]) -> Vec<u8> {
    let mut builder = tar::Builder::new(Vec::new());

    for (name, entry_type, contents) in entries {
        let is_link = entry_type.is_symlink() || entry_type.is_hard_link();
        let data: &[u8] = if is_link { &[] } else { contents };

        let mut header = tar::Header::new_gnu();
        let raw_header = header.as_old_mut();
        raw_header.name[..name.len()].copy_from_slice(name.as_bytes());
        if is_link {
            raw_header.linkname[..contents.len()].copy_from_slice(contents);
        }
        header.set_size(data.len() as u64);
        header.set_mode(0o644);
        header.set_entry_type(*entry_type);
        header.set_cksum();
        builder.append(&header, data).unwrap();
    }

    builder.into_inner().unwrap()
}

pub fn gzip(contents: &[u8]) -> Vec<u8> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(contents).unwrap();
    encoder.finish().unwrap()
}

pub fn city_mmdb() -> Vec<u8> {
    std::fs::read(
        test_data_dir()
            .join(format!("{CITY_VARIANT}_1"))
            .join(format!("{CITY_VARIANT}.mmdb")),
    )
    .unwrap()
}

/// `mmdb` as if it was built at `build_epoch`
pub fn mmdb_built_at(mmdb: &[u8], build_epoch: u32) -> Vec<u8> {
    // The key in the metadata map, then its value: an unsigned 64 bit integer of four bytes
    const KEY: &[u8] = b"build_epoch\x04\x02";

    let metadata = mmdb
        .windows(14)
        .rposition(|window| window == b"\xab\xcd\xefMaxMind.com")
        .unwrap();
    let key = mmdb[metadata..]
        .windows(KEY.len())
        .position(|window| window == KEY)
        .unwrap();
    let value = metadata + key + KEY.len();

    let mut mmdb = mmdb.to_vec();
    mmdb[value..value + 4].copy_from_slice(&build_epoch.to_be_bytes());
    mmdb
}

/// Builds a ZIP archive of deflated files with the given raw (unvalidated) entry names.
pub fn zip_archive(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));

    for (name, contents) in entries {
        writer
            .start_file(*name, zip::write::SimpleFileOptions::default())
            .unwrap();
        writer.write_all(contents).unwrap();
    }

    writer.finish().unwrap().into_inner()
}

/// Builds the archive of an IP2Location package: the database as `db_name`, next to text files.
pub fn ip2location_archive(db_name: &str, db: &[u8]) -> Vec<u8> {
    zip_archive(&[
        ("LICENSE_LITE.TXT", b"license"),
        ("README_LITE.TXT", b"readme"),
        (db_name, db),
    ])
}

pub fn ip2location_config(code: &str, server_uri: &str) -> Ip2LocationConfig {
    Ip2LocationConfig {
        code: code.to_string(),
        url_template: format!("{server_uri}/download?token={{TOKEN}}&file={{CODE}}"),
        token: Some(IP2LOCATION_TOKEN.to_string()),
    }
}

/// The IP2Location source of the package `code` that downloads from `server_uri`
pub fn ip2location_source(code: &str, server_uri: &str) -> Source {
    Source::Ip2Location(Ip2LocationSource::new(ip2location_config(code, server_uri)))
}

pub fn url_config(name: &str, url: &str) -> UrlConfig {
    UrlConfig {
        name: name.to_string(),
        url: url.to_string(),
        allow_http: false,
    }
}

/// The URL source that downloads the database `name` from `url`
pub fn url_source(name: &str, url: &str) -> Source {
    Source::Url(UrlSource::new(url_config(name, url)))
}

pub fn maxmind_config(variant: &str, server_uri: &str) -> MaxmindConfig {
    MaxmindConfig {
        variant: variant.to_string(),
        url_template: format!("{server_uri}/geoip/databases/{{VARIANT}}/download"),
        allow_http: false,
        account_id: Some(ACCOUNT_ID.to_string()),
        license_key: Some(LICENSE_KEY.to_string()),
    }
}

/// The MaxMind source of `variant` that downloads from `server_uri`
pub fn source(variant: &str, server_uri: &str) -> Source {
    Source::Maxmind(MaxmindSource::new(maxmind_config(variant, server_uri)))
}

/// The MaxMind source of `variant` without credentials, so it cannot download anything
pub fn source_without_credentials(variant: &str) -> Source {
    Source::Maxmind(MaxmindSource::new(MaxmindConfig {
        variant: variant.to_string(),
        ..MaxmindConfig::default()
    }))
}

pub fn archive_response(dir_name: &str, body: Vec<u8>) -> wiremock::ResponseTemplate {
    wiremock::ResponseTemplate::new(200)
        .insert_header(
            "content-disposition",
            format!("attachment; filename={dir_name}.tar.gz").as_str(),
        )
        .set_body_bytes(body)
}

pub fn dir_names(path: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(path)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

/// Values of the MMDB data format, for the records of `mmdb_of_two_records`
pub mod mmdb_value {
    /// The control bytes of a value: its type and its size, or its length for a map or an array
    fn control(type_number: u8, size: usize) -> Vec<u8> {
        let (size_bits, size_bytes) = match size {
            0..29 => (size as u8, vec![]),
            29..285 => (29, vec![(size - 29) as u8]),
            285..65_821 => (30, ((size - 285) as u16).to_be_bytes().to_vec()),
            _ => panic!("not supported: a size of {size}"),
        };

        let mut control = match type_number {
            0..8 => vec![(type_number << 5) | size_bits],
            _ => vec![size_bits, type_number - 7],
        };
        control.extend(size_bytes);
        control
    }

    fn value(type_number: u8, payload: &[u8]) -> Vec<u8> {
        [control(type_number, payload.len()).as_slice(), payload].concat()
    }

    /// A pointer to the value at `offset` of the data section
    pub fn pointer(offset: usize) -> Vec<u8> {
        assert!(offset < 2048);
        vec![0x20 | (offset >> 8) as u8, offset as u8]
    }

    pub fn string(string: &str) -> Vec<u8> {
        value(2, string.as_bytes())
    }

    pub fn double(double: f64) -> Vec<u8> {
        value(3, &double.to_be_bytes())
    }

    pub fn bytes(bytes: &[u8]) -> Vec<u8> {
        value(4, bytes)
    }

    pub fn uint16(uint: u16) -> Vec<u8> {
        value(5, &uint.to_be_bytes())
    }

    pub fn uint32(uint: u32) -> Vec<u8> {
        value(6, &uint.to_be_bytes())
    }

    /// The start of a map, its keys and values follow in turns
    pub fn map(entries: usize) -> Vec<u8> {
        control(7, entries)
    }

    pub fn int32(int: i32) -> Vec<u8> {
        value(8, &int.to_be_bytes())
    }

    pub fn uint64(uint: u64) -> Vec<u8> {
        value(9, &uint.to_be_bytes())
    }

    pub fn uint128(uint: u128) -> Vec<u8> {
        value(10, &uint.to_be_bytes())
    }

    /// The start of an array, its elements follow
    pub fn array(len: usize) -> Vec<u8> {
        control(11, len)
    }

    pub fn boolean(boolean: bool) -> Vec<u8> {
        control(14, usize::from(boolean))
    }

    pub fn float(float: f32) -> Vec<u8> {
        value(15, &float.to_be_bytes())
    }
}

/// An IPv4 database of two records: `low` for the addresses below 128.0.0.0, `high` for the
/// others. They are MMDB data as it is stored, so a test can store what no writer would. The data
/// section is `low` followed by `high`.
pub fn mmdb_of_two_records(low: &[u8], high: &[u8]) -> Vec<u8> {
    use mmdb_value::{array, map, string, uint16, uint32, uint64};

    const NODE_COUNT: u32 = 1;
    const DATA_SEPARATOR: [u8; 16] = [0; 16];

    // A record of the search tree beyond the node count points into the data section
    let tree_record = |offset: usize| {
        let record = NODE_COUNT + DATA_SEPARATOR.len() as u32 + offset as u32;
        record.to_be_bytes()[1..].to_vec()
    };

    [
        // The one node of the tree: the first bit of an address decides
        tree_record(0),
        tree_record(low.len()),
        DATA_SEPARATOR.to_vec(),
        low.to_vec(),
        high.to_vec(),
        b"\xab\xcd\xefMaxMind.com".to_vec(),
        map(9),
        string("binary_format_major_version"),
        uint16(2),
        string("binary_format_minor_version"),
        uint16(0),
        string("build_epoch"),
        uint64(u64::from(CITY_BUILD_EPOCH)),
        string("database_type"),
        string("Test"),
        string("description"),
        map(0),
        string("ip_version"),
        uint16(4),
        string("languages"),
        array(0),
        string("node_count"),
        uint32(NODE_COUNT),
        string("record_size"),
        uint16(24),
    ]
    .concat()
}

/// IP2Location's BIN format, written from its description and not from the reader's code: a
/// header of 64 bytes, an index for each address family, the IPv4 rows, the IPv6 rows and the
/// strings. Numbers are little-endian. The header counts places in the file from 1, a pointer to
/// a string counts from 0.
pub mod bin {
    pub const IP2LOCATION: u8 = 1;
    pub const IP2PROXY: u8 = 2;

    const HEADER_LEN: usize = 64;
    const INDEX_ENTRIES: usize = 65_536;

    /// A column of a row, four bytes
    #[derive(Debug, Clone, PartialEq)]
    pub enum Cell {
        /// A pointer to a string: its length in one byte, then its bytes
        Text(Vec<u8>),
        /// A pointer to the country code. The name is a string of its own three bytes further.
        Country(Vec<u8>, Vec<u8>),
        /// A 32 bit float in the column itself
        Float(f32),
        /// The four bytes as they are, for a pointer that no writer would store
        Raw(u32),
    }

    pub fn text(text: &str) -> Cell {
        Cell::Text(text.as_bytes().to_vec())
    }

    pub fn country(code: &str, name: &str) -> Cell {
        Cell::Country(code.as_bytes().to_vec(), name.as_bytes().to_vec())
    }

    #[derive(Debug, Clone)]
    pub struct BinFile {
        pub product: u8,
        pub package_type: u8,
        /// The build date: the years since 2000, the month and the day
        pub date: (u8, u8, u8),
        /// The first address of each row and its columns, sorted by address. A row ends where
        /// the next one starts.
        pub ipv4: Vec<(u32, Vec<Cell>)>,
        /// No rows: a file without IPv6
        pub ipv6: Vec<(u128, Vec<Cell>)>,
        /// Whether the tables have an index, older files have none
        pub indexed: bool,
    }

    impl BinFile {
        /// A row has one column more than its cells: the address it starts with
        fn columns(&self) -> usize {
            self.ipv4[0].1.len() + 1
        }

        pub fn build(&self) -> Vec<u8> {
            let columns = self.columns();
            let has_ipv6 = !self.ipv6.is_empty();
            let index_len = 8 * INDEX_ENTRIES;

            // Every table ends with a row at the last address, which only ends the row before it
            let ipv4_rows = self.ipv4.len() + 1;
            let ipv6_rows = if has_ipv6 { self.ipv6.len() + 1 } else { 0 };
            let ipv4_row_len = 4 * columns;
            let ipv6_row_len = 16 + 4 * (columns - 1);

            let mut offset = HEADER_LEN;
            let mut part = |len: usize| {
                let start = offset;
                offset += len;
                start
            };
            let ipv4_index = self.indexed.then(|| part(index_len));
            let ipv6_index = (self.indexed && has_ipv6).then(|| part(index_len));
            let ipv4_start = part(ipv4_rows * ipv4_row_len);
            let ipv6_start = part(ipv6_rows * ipv6_row_len);
            let strings_start = offset;

            let mut strings = Vec::new();
            let mut cell_bytes = |cell: &Cell| match cell {
                Cell::Float(float) => float.to_le_bytes(),
                Cell::Raw(bytes) => bytes.to_le_bytes(),
                Cell::Text(text) => {
                    let pointer = strings_start + strings.len();
                    strings.push(u8::try_from(text.len()).unwrap());
                    strings.extend_from_slice(text);
                    (pointer as u32).to_le_bytes()
                }
                Cell::Country(code, name) => {
                    assert!(code.len() <= 2, "the name is three bytes behind the code");
                    let pointer = strings_start + strings.len();
                    strings.push(code.len() as u8);
                    strings.extend_from_slice(code);
                    strings.resize(pointer - strings_start + 3, b' ');
                    strings.push(u8::try_from(name.len()).unwrap());
                    strings.extend_from_slice(name);
                    (pointer as u32).to_le_bytes()
                }
            };

            let mut ipv4_table = Vec::new();
            for (first, cells) in &self.ipv4 {
                assert_eq!(cells.len() + 1, columns);
                ipv4_table.extend_from_slice(&first.to_le_bytes());
                ipv4_table.extend(cells.iter().flat_map(&mut cell_bytes));
            }
            ipv4_table.extend_from_slice(&u32::MAX.to_le_bytes());
            ipv4_table.resize(ipv4_rows * ipv4_row_len, 0);

            let mut ipv6_table = Vec::new();
            for (first, cells) in &self.ipv6 {
                assert_eq!(cells.len() + 1, columns);
                ipv6_table.extend_from_slice(&first.to_le_bytes());
                ipv6_table.extend(cells.iter().flat_map(&mut cell_bytes));
            }
            if has_ipv6 {
                ipv6_table.extend_from_slice(&u128::MAX.to_le_bytes());
                ipv6_table.resize(ipv6_rows * ipv6_row_len, 0);
            }

            // In the header a place counts from 1. A file without IPv6 rows has 1 as their
            // place and as the place of their index, as the files of IP2Location have.
            let place = |offset: usize| offset as u32 + 1;
            let file_len = strings_start + strings.len();

            let mut file = vec![0; HEADER_LEN];
            file[0] = self.package_type;
            file[1] = columns as u8;
            file[2] = self.date.0;
            file[3] = self.date.1;
            file[4] = self.date.2;
            file[5..9].copy_from_slice(&(ipv4_rows as u32).to_le_bytes());
            file[9..13].copy_from_slice(&place(ipv4_start).to_le_bytes());
            file[13..17].copy_from_slice(&(ipv6_rows as u32).to_le_bytes());
            file[17..21]
                .copy_from_slice(&place(if has_ipv6 { ipv6_start } else { 0 }).to_le_bytes());
            file[21..25].copy_from_slice(&ipv4_index.map_or(0, place).to_le_bytes());
            file[25..29]
                .copy_from_slice(&ipv6_index.map_or(u32::from(!has_ipv6), place).to_le_bytes());
            file[29] = self.product;
            file[30] = 1;
            file[31..35].copy_from_slice(&(file_len as u32).to_le_bytes());

            if self.indexed {
                let firsts: Vec<u128> = self.ipv4.iter().map(|row| u128::from(row.0)).collect();
                file.extend(index(&firsts, 16));
            }
            if self.indexed && has_ipv6 {
                let firsts: Vec<u128> = self.ipv6.iter().map(|row| row.0).collect();
                file.extend(index(&firsts, 112));
            }

            assert_eq!(file.len(), ipv4_start);
            file.extend(ipv4_table);
            assert_eq!(file.len(), ipv6_start);
            file.extend(ipv6_table);
            file.extend(strings);
            assert_eq!(file.len(), file_len);

            file
        }
    }

    /// For each value of the first 16 bits of an address (`address >> shift`): the row that the
    /// first address with these bits is in, and the row that the last one is in
    fn index(firsts: &[u128], shift: u32) -> Vec<u8> {
        // The row that starts at or below the address, the first one if there is none
        let row_of = |address: u128| {
            firsts
                .partition_point(|first| *first <= address)
                .saturating_sub(1) as u32
        };

        (0..INDEX_ENTRIES as u128)
            .flat_map(|prefix| {
                let first = prefix << shift;
                let last = first | ((1 << shift) - 1);

                [row_of(first).to_le_bytes(), row_of(last).to_le_bytes()].concat()
            })
            .collect()
    }

    /// The columns of a row of the package `DB11`: country, region, city, latitude, longitude,
    /// ZIP code and time zone
    pub fn db11_row(
        place: [&str; 4],
        position: (f32, f32),
        zip: &str,
        time_zone: &str,
    ) -> Vec<Cell> {
        let [code, name, region, city] = place;

        vec![
            country(code, name),
            text(region),
            text(city),
            Cell::Float(position.0),
            Cell::Float(position.1),
            text(zip),
            text(time_zone),
        ]
    }

    /// A row as IP2Location stores it for a range that it has no data for
    pub fn db11_unknown() -> Vec<Cell> {
        db11_row(["-", "-", "-", "-"], (0.0, 0.0), "-", "-")
    }

    /// An IP2Location file of the package `DB11` with IPv4 and IPv6 rows and an index, built on
    /// `date`. `8.8.8.0/24` and `2a00:1450::/32` are in the United States, the rows around them
    /// in other places.
    pub fn db11(date: (u8, u8, u8)) -> BinFile {
        let brisbane = db11_row(
            ["AU", "Australia", "Queensland", "Brisbane"],
            (-27.5, 153.0),
            "4000",
            "+10:00",
        );
        let fuzhou = db11_row(
            ["CN", "China", "Fujian", "Fuzhou"],
            (26.0625, 119.25),
            "350004",
            "+08:00",
        );
        let mountain_view = db11_row(
            [
                "US",
                "United States of America",
                "California",
                "Mountain View",
            ],
            (37.375, -122.125),
            "94043",
            "-07:00",
        );
        let tokyo = db11_row(
            ["JP", "Japan", "Tokyo", "Tokyo"],
            (35.75, 139.75),
            "100-0001",
            "+09:00",
        );
        let last = db11_row(["ZZ", "Last row", "-", "-"], (0.0, 0.0), "-", "-");

        BinFile {
            product: IP2LOCATION,
            package_type: 11,
            date,
            ipv4: vec![
                (0, db11_unknown()),
                (0x0100_0000, brisbane),
                (0x0100_0100, fuzhou),
                (0x0808_0800, mountain_view.clone()),
                (0x0808_0900, db11_unknown()),
                (0xf000_0000, last.clone()),
            ],
            ipv6: vec![
                (0, db11_unknown()),
                (0x2001_0200 << 96, tokyo),
                (0x2001_0201 << 96, db11_unknown()),
                (0x2a00_1450 << 96, mountain_view),
                (0x2a00_1451 << 96, db11_unknown()),
                (0xff00 << 112, last),
            ],
            indexed: true,
        }
    }

    /// The record of `db11` for `8.8.8.0/24` and `2a00:1450::/32`
    pub const DB11_MOUNTAIN_VIEW: &str = r#"{"country_code":"US","country_name":"United States of America","region_name":"California","city_name":"Mountain View","latitude":37.375,"longitude":-122.125,"zip_code":"94043","time_zone":"-07:00"}"#;

    /// The record of `db11` for a range without data
    pub const DB11_UNKNOWN: &str = r#"{"country_code":"-","country_name":"-","region_name":"-","city_name":"-","latitude":0.0,"longitude":0.0,"zip_code":"-","time_zone":"-"}"#;

    /// An IP2Proxy file of the package `PX2` (proxy type and country) with IPv4 and IPv6 rows
    /// and an index, built on `date`. `8.8.8.0/24` and `2a00:1450::/32` are a VPN in the United
    /// States.
    pub fn px2(date: (u8, u8, u8)) -> BinFile {
        let row =
            |proxy_type: &str, code: &str, name: &str| vec![text(proxy_type), country(code, name)];
        let none = || row("-", "-", "-");
        let vpn = || row("VPN", "US", "United States of America");

        BinFile {
            product: IP2PROXY,
            package_type: 2,
            date,
            ipv4: vec![
                (0, none()),
                (0x0100_0000, row("DCH", "AU", "Australia")),
                (0x0100_0100, none()),
                (0x0808_0800, vpn()),
                (0x0808_0900, none()),
            ],
            ipv6: vec![
                (0, none()),
                (0x2a00_1450 << 96, vpn()),
                (0x2a00_1451 << 96, none()),
            ],
            indexed: true,
        }
    }

    /// The record of `px2` for `8.8.8.0/24` and `2a00:1450::/32`
    pub const PX2_VPN: &str = r#"{"country_code":"US","country_name":"United States of America","proxy_type":"VPN","is_proxy":1}"#;

    /// The record of `px2` for a range that is no proxy
    pub const PX2_NONE: &str =
        r#"{"country_code":"-","country_name":"-","proxy_type":"-","is_proxy":0}"#;

    /// Overwrites four bytes of a file, e.g. a field of the header
    pub fn set_u32(file: &mut [u8], offset: usize, value: u32) {
        file[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }

    pub fn u32_at(file: &[u8], offset: usize) -> u32 {
        u32::from_le_bytes(file[offset..offset + 4].try_into().unwrap())
    }
}

/// The samples of a Prometheus text exposition, by series (`name{labels}` as written), after
/// checking its format: every sample belongs to the family of the `# HELP` and `# TYPE` lines
/// before it, names and labels are well formed, values are numbers and no series is repeated.
pub fn metric_samples(text: &str) -> std::collections::HashMap<String, f64> {
    let is_name = |name: &str| {
        name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    };
    let mut samples = std::collections::HashMap::new();
    let mut family: Option<(String, String)> = None;
    let mut help: Option<String> = None;

    assert!(text.ends_with('\n'), "{text}");

    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("# HELP ") {
            let (name, text) = rest.split_once(' ').unwrap();
            assert!(is_name(name) && !text.is_empty(), "{line}");
            help = Some(name.to_string());
            continue;
        }

        if let Some(rest) = line.strip_prefix("# TYPE ") {
            let (name, kind) = rest.split_once(' ').unwrap();
            assert_eq!(help.take().as_deref(), Some(name), "{line}");
            assert!(["counter", "gauge", "histogram"].contains(&kind), "{line}");
            family = Some((name.to_string(), kind.to_string()));
            continue;
        }

        let (series, value) = line.rsplit_once(' ').unwrap();
        let name = series.split_once('{').map_or(series, |(name, _)| name);
        let (family_name, kind) = family.as_ref().expect(line);
        let allowed: Vec<String> = if kind == "histogram" {
            ["_bucket", "_sum", "_count"]
                .iter()
                .map(|suffix| format!("{family_name}{suffix}"))
                .collect()
        } else {
            vec![family_name.clone()]
        };

        assert!(allowed.iter().any(|allowed| allowed == name), "{line}");

        if let Some(labels) = series
            .strip_prefix(name)
            .filter(|labels| !labels.is_empty())
        {
            let labels = labels
                .strip_prefix('{')
                .and_then(|labels| labels.strip_suffix('}'))
                .expect(line);

            for label in labels.split("\",") {
                let (label, value) = label.split_once("=\"").expect(line);
                assert!(is_name(label), "{line}");
                assert!(!value.trim_end_matches('"').contains('"'), "{line}");
            }
        }

        let value: f64 = value.parse().expect(line);
        assert!(value.is_finite() && value >= 0.0, "{line}");
        assert!(
            samples.insert(series.to_string(), value).is_none(),
            "{line}"
        );
    }

    samples
}
