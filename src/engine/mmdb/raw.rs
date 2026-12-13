//! Transcodes an MMDB record into JSON while the decoder walks it, without a value tree.
//!
//! How a value is written:
//!
//! * Maps and arrays keep the order in which they are stored. A key of a map must be a string, as
//!   the format requires, any other key fails the record. A key that is stored twice is written
//!   twice.
//! * Integers are written in full, also the 128 bit ones. A JSON number has no size, but most
//!   clients read it as a 64 bit float and lose the digits beyond 2^53.
//! * Floats are written in their shortest form that reads back as the same value, and a 32 bit
//!   float is not widened first. Infinity and NaN are `null`, as in `serde_json`.
//! * Byte strings are arrays of numbers, as in `serde_json`.
//! * A record need not be a map. Whatever is stored is written, so it may be a string or an array.
//!
//! The decoder bounds a record: 512 levels of maps, arrays and pointers, 65 536 values, and 2 MiB
//! of strings and bytes. A record beyond that fails like a damaged one, and the caller rolls back
//! what was written of it, as it does with a record of more than `MAX_RECORD_BYTES`. The decoder
//! and the writer call each other once per level: 512 levels take less than 128 KiB of stack in a
//! release build, but about 3 MB in an unoptimized one.

use maxminddb::LookupResult;
use serde::de::{DeserializeSeed, Deserializer, Error, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Serialize};
use std::{cell::RefCell, fmt, mem};

thread_local! {
    /// The response body while a record is decoded, empty at any other time.
    ///
    /// `LookupResult::decode` takes a type and no seed, so this is the way in for the body.
    static BODY: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
}

/// Writes the record of `result` into `out`. Returns false if there is none or if it cannot be
/// decoded, which may leave a part of it in `out`.
pub(super) fn write_record(result: &LookupResult<'_, Vec<u8>>, out: &mut Vec<u8>) -> bool {
    with_body(out, || result.decode::<Transcoded>()).is_ok_and(|record| record.is_some())
}

/// Runs `decode` with `out` as the body that `Transcoded` writes into
fn with_body<T>(out: &mut Vec<u8>, decode: impl FnOnce() -> T) -> T {
    let _lent = Lent::new(out);

    decode()
}

/// Keeps a buffer in `BODY` for as long as it lives, also when the decoder fails or panics
struct Lent<'a>(&'a mut Vec<u8>);

impl<'a> Lent<'a> {
    fn new(out: &'a mut Vec<u8>) -> Self {
        BODY.with_borrow_mut(|body| mem::swap(body, out));

        Self(out)
    }
}

impl Drop for Lent<'_> {
    fn drop(&mut self) {
        BODY.with_borrow_mut(|body| mem::swap(body, self.0));
    }
}

/// A record that was written into `BODY` while it was decoded. Only to be decoded in `with_body`.
struct Transcoded;

impl<'de> Deserialize<'de> for Transcoded {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        BODY.with_borrow_mut(|body| deserializer.deserialize_any(ValueWriter(body)))?;

        Ok(Self)
    }
}

fn write_json<E: Error>(out: &mut Vec<u8>, value: impl Serialize) -> Result<(), E> {
    serde_json::to_writer(out, &value).map_err(E::custom)
}

/// Writes the next value of any type
struct ValueWriter<'a>(&'a mut Vec<u8>);

impl<'de> DeserializeSeed<'de> for ValueWriter<'_> {
    type Value = ();

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<(), D::Error> {
        deserializer.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for ValueWriter<'_> {
    type Value = ();

    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a value of an MMDB record")
    }

    fn visit_bool<E: Error>(self, value: bool) -> Result<(), E> {
        write_json(self.0, value)
    }

    fn visit_i64<E: Error>(self, value: i64) -> Result<(), E> {
        write_json(self.0, value)
    }

    fn visit_u64<E: Error>(self, value: u64) -> Result<(), E> {
        write_json(self.0, value)
    }

    fn visit_u128<E: Error>(self, value: u128) -> Result<(), E> {
        write_json(self.0, value)
    }

    // Without this, serde widens the value to 64 bits, and 1.1 is written as 1.100000023841858
    fn visit_f32<E: Error>(self, value: f32) -> Result<(), E> {
        write_json(self.0, value)
    }

    fn visit_f64<E: Error>(self, value: f64) -> Result<(), E> {
        write_json(self.0, value)
    }

    fn visit_str<E: Error>(self, value: &str) -> Result<(), E> {
        write_json(self.0, value)
    }

    fn visit_bytes<E: Error>(self, value: &[u8]) -> Result<(), E> {
        write_json(self.0, value)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<(), A::Error> {
        self.0.push(b'[');

        if seq.next_element_seed(ValueWriter(self.0))?.is_some() {
            loop {
                let end = self.0.len();
                self.0.push(b',');

                if seq.next_element_seed(ValueWriter(self.0))?.is_none() {
                    self.0.truncate(end);
                    break;
                }
            }
        }

        self.0.push(b']');

        Ok(())
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
        self.0.push(b'{');

        if map.next_key_seed(KeyWriter(self.0))?.is_some() {
            loop {
                self.0.push(b':');
                map.next_value_seed(ValueWriter(self.0))?;

                let end = self.0.len();
                self.0.push(b',');

                if map.next_key_seed(KeyWriter(self.0))?.is_none() {
                    self.0.truncate(end);
                    break;
                }
            }
        }

        self.0.push(b'}');

        Ok(())
    }
}

/// Writes the next value as the key of a map.
///
/// It asks for a string, so the decoder refuses a key of any other type. Such a key would not be
/// valid JSON.
struct KeyWriter<'a>(&'a mut Vec<u8>);

impl<'de> DeserializeSeed<'de> for KeyWriter<'_> {
    type Value = ();

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<(), D::Error> {
        deserializer.deserialize_str(self)
    }
}

impl Visitor<'_> for KeyWriter<'_> {
    type Value = ();

    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a string as the key of a map")
    }

    fn visit_str<E: Error>(self, value: &str) -> Result<(), E> {
        write_json(self.0, value)
    }
}

#[cfg(test)]
mod tests {
    use super::{BODY, Transcoded, with_body, write_record};
    use maxminddb::Reader;
    use serde::Deserialize;
    use serde::de::value::{BytesDeserializer, Error, MapDeserializer};
    use serde::de::{DeserializeSeed, Deserializer, IntoDeserializer, MapAccess, Visitor};
    use serde::forward_to_deserialize_any;
    use serde_json::json;
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::path::Path;

    /// The JSON of what `deserializer` holds, or what was written of it until it failed
    fn transcode<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, String> {
        let mut out = b"body".to_vec();
        let decoded = with_body(&mut out, || Transcoded::deserialize(deserializer));

        assert!(body_is_returned());

        let written = String::from_utf8(out).unwrap();
        let written = written.strip_prefix("body").unwrap().to_string();

        match decoded {
            Ok(Transcoded) => Ok(written),
            Err(_) => Err(written),
        }
    }

    fn body_is_returned() -> bool {
        BODY.with_borrow(|body| body.is_empty() && body.capacity() == 0)
    }

    /// A map of `entries` entries `"key": 7` that fails where its next entry would start
    struct BrokenMap {
        entries: usize,
        panics: bool,
    }

    impl<'de> Deserializer<'de> for BrokenMap {
        type Error = Error;

        fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
            visitor.visit_map(self)
        }

        forward_to_deserialize_any! {
            bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string bytes byte_buf
            option unit unit_struct newtype_struct seq tuple tuple_struct map struct enum identifier
            ignored_any
        }
    }

    impl<'de> MapAccess<'de> for BrokenMap {
        type Error = Error;

        fn next_key_seed<K: DeserializeSeed<'de>>(
            &mut self,
            seed: K,
        ) -> Result<Option<K::Value>, Error> {
            if self.entries == 0 {
                assert!(!self.panics, "broken map");

                return Err(serde::de::Error::custom("broken map"));
            }

            self.entries -= 1;
            seed.deserialize("key".into_deserializer()).map(Some)
        }

        fn next_value_seed<V: DeserializeSeed<'de>>(&mut self, seed: V) -> Result<V::Value, Error> {
            seed.deserialize(7u16.into_deserializer())
        }
    }

    #[test]
    fn test_every_data_type_of_the_decoder_database() {
        let reader = Reader::open_readfile(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests-data/MaxMind-DB-test-decoder_1/MaxMind-DB-test-decoder.mmdb"),
        )
        .unwrap();

        // The engine never looks up the last two, they are special addresses. Their records hold
        // the lowest and the highest value of every type, and infinity for the floats.
        for (ip, expected) in [
            (
                "1.1.1.1",
                r#"{"array":[1,2,3],"boolean":true,"bytes":[0,0,0,42],"double":42.123456,"float":1.1,"int32":-268435456,"map":{"mapX":{"arrayX":[7,8,9],"utf8_stringX":"hello"}},"uint128":1329227995784915872903807060280344576,"uint16":100,"uint32":268435456,"uint64":1152921504606846976,"utf8_string":"unicode! ☯ - ♫"}"#,
            ),
            (
                "0.0.0.0",
                r#"{"array":[],"boolean":false,"bytes":[],"double":0.0,"float":0.0,"int32":0,"map":{},"uint128":0,"uint16":0,"uint32":0,"uint64":0,"utf8_string":""}"#,
            ),
            (
                "255.255.255.255",
                r#"{"double":null,"float":null,"int32":2147483647,"uint128":340282366920938463463374607431768211455,"uint16":65535,"uint32":4294967295,"uint64":18446744073709551615}"#,
            ),
        ] {
            let mut out = b"body".to_vec();

            assert!(write_record(
                &reader.lookup(ip.parse().unwrap()).unwrap(),
                &mut out
            ));
            assert!(body_is_returned());
            assert_eq!(
                String::from_utf8(out).unwrap(),
                format!("body{expected}"),
                "{ip}"
            );
        }

        // Not in the database
        let mut out = b"body".to_vec();

        assert!(!write_record(
            &reader.lookup("9.9.9.9".parse().unwrap()).unwrap(),
            &mut out
        ));
        assert!(body_is_returned());
        assert_eq!(out, b"body");
    }

    #[test]
    fn test_values_are_written_like_serde_json() {
        for value in [
            json!({}),
            json!([]),
            json!(""),
            json!(false),
            json!(0),
            json!({"a": {}, "b": [], "c": [[]], "d": [{}, {"e": [1, [2, [3]]]}]}),
            json!([
                "\"quoted\" \\ / \n \t \u{1} \u{7f} ☯ \u{1F600}",
                "<script>&'"
            ]),
            json!({"\"key\"\n": 1, "": 2, "ключ": 3}),
            json!([u64::MAX, i64::MIN, -1, 1.5, -0.0, 1e300, 1e-7, 0.1]),
        ] {
            assert_eq!(
                transcode(&value),
                Ok(serde_json::to_string(&value).unwrap()),
                "{value}"
            );
        }
    }

    #[test]
    fn test_scalars() {
        fn scalar<'de>(value: impl IntoDeserializer<'de, Error>) -> String {
            transcode(value.into_deserializer()).unwrap()
        }

        assert_eq!(scalar(1.1f32), "1.1");
        assert_eq!(scalar(f64::from(1.1f32)), "1.100000023841858");
        assert_eq!(scalar(f32::MAX), serde_json::to_string(&f32::MAX).unwrap());
        assert_ne!(
            scalar(f32::MAX),
            serde_json::to_string(&f64::from(f32::MAX)).unwrap()
        );
        assert_eq!(scalar(42.123456f64), "42.123456");

        for float in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert_eq!(scalar(float), "null");
            assert_eq!(scalar(f64::from(float)), "null");
        }

        assert_eq!(scalar(u128::MAX), "340282366920938463463374607431768211455");
        assert_eq!(scalar(u64::MAX), "18446744073709551615");
        assert_eq!(scalar(i32::MIN), "-2147483648");
        assert_eq!(scalar(u16::MAX), "65535");
        assert_eq!(scalar(true), "true");
        assert_eq!(scalar("a \"string\""), r#""a \"string\"""#);

        let bytes = |bytes| transcode(BytesDeserializer::<Error>::new(bytes)).unwrap();

        assert_eq!(bytes(&[0, 9, 255]), "[0,9,255]");
        assert_eq!(bytes(&[]), "[]");
    }

    /// Nothing but a string is valid JSON as a key, and the format has no value like `null`
    #[test]
    fn test_a_value_that_cannot_be_written_fails_the_record() {
        let integer_key = MapDeserializer::<_, Error>::new([(1u32, 2u32)].into_iter());
        assert_eq!(transcode(integer_key), Err("{".to_string()));

        let second_key = MapDeserializer::<_, serde_json::Error>::new(
            [(json!("a"), json!(1)), (json!(["b"]), json!(2))].into_iter(),
        );
        assert_eq!(transcode(second_key), Err(r#"{"a":1,"#.to_string()));

        assert_eq!(transcode(json!(null)), Err(String::new()));
        assert_eq!(transcode(json!([1, null])), Err("[1,".to_string()));
        assert_eq!(
            transcode(json!({"a": [{"b": null}]})),
            Err(r#"{"a":[{"b":"#.to_string())
        );
    }

    /// The body comes back with what was written until then, and the next record is not affected
    #[test]
    fn test_a_decoder_that_fails_in_the_middle_of_a_record() {
        for (entries, written) in [(0, "{"), (1, r#"{"key":7,"#), (2, r#"{"key":7,"key":7,"#)] {
            let broken = BrokenMap {
                entries,
                panics: false,
            };

            assert_eq!(transcode(broken), Err(written.to_string()));
            assert_eq!(transcode(json!({"a": 1})).unwrap(), r#"{"a":1}"#);
        }
    }

    #[test]
    fn test_a_decoder_that_panics_in_the_middle_of_a_record() {
        let mut out = b"body".to_vec();

        let panic = catch_unwind(AssertUnwindSafe(|| {
            let broken = BrokenMap {
                entries: 1,
                panics: true,
            };

            with_body(&mut out, || Transcoded::deserialize(broken))
        }));

        assert!(panic.is_err());
        assert!(body_is_returned());
        assert_eq!(out, br#"body{"key":7,"#);

        // On the thread that panicked
        assert_eq!(transcode(json!({"a": 1})).unwrap(), r#"{"a":1}"#);
    }
}
