mod raw;

use super::{LookupType, write_map};
use maxminddb::{MaxMindDbError, Reader, geoip2};
use serde::{Deserialize, Serialize};
use std::{net::IpAddr, path::Path};

/// MMDB files. The typed lookups expect the record layout of MaxMind's GeoIP2 and GeoLite2
/// databases, `raw` takes any layout.
#[derive(Debug)]
pub struct MmdbEngine {
    reader: Reader<Vec<u8>>,
}

impl MmdbEngine {
    pub fn open(path: &Path) -> Result<Self, MaxMindDbError> {
        Ok(Self {
            reader: Reader::open_readfile(path)?,
        })
    }

    pub fn build_epoch(&self) -> u64 {
        self.reader.metadata().build_epoch
    }

    pub fn write_results(&self, lookup_type: LookupType, ips: &[IpAddr], out: &mut Vec<u8>) {
        match lookup_type {
            LookupType::AnonymousIp => self.write_typed::<geoip2::AnonymousIp>(ips, out),
            LookupType::Asn => self.write_typed::<geoip2::Asn>(ips, out),
            LookupType::City => self.write_typed::<geoip2::City>(ips, out),
            LookupType::ConnectionType => self.write_typed::<geoip2::ConnectionType>(ips, out),
            LookupType::Country => self.write_typed::<geoip2::Country>(ips, out),
            LookupType::DensityIncome => self.write_typed::<geoip2::DensityIncome>(ips, out),
            LookupType::Enterprise => self.write_typed::<geoip2::Enterprise>(ips, out),
            LookupType::Isp => self.write_typed::<geoip2::Isp>(ips, out),
<<<<<<< 2c7a1dd
            // The records of IP2Location's BIN files
            LookupType::Ip2Location | LookupType::Ip2Proxy => write_map(ips, out, |_, _| false),
=======
>>>>>>> origin/main
            LookupType::Raw => self.write_raw(ips, out),
        }
    }

    /// Serializes each record straight into `out`, borrowing its strings from the database
    #[inline]
    fn write_typed<'de, T>(&'de self, ips: &[IpAddr], out: &mut Vec<u8>)
    where
        T: Deserialize<'de> + Serialize,
    {
        write_map(ips, out, |ip, out| {
            let record: Option<T> = self
                .reader
                .lookup(ip)
                .and_then(|result| result.decode())
                .ok()
                .flatten();

            record.is_some_and(|record| serde_json::to_writer(out, &record).is_ok())
        });
    }

    /// Writes each record as it is stored, whatever its layout
    fn write_raw(&self, ips: &[IpAddr], out: &mut Vec<u8>) {
        write_map(ips, out, |ip, out| {
            self.reader
                .lookup(ip)
                .is_ok_and(|result| raw::write_record(&result, out))
        });
    }
}
