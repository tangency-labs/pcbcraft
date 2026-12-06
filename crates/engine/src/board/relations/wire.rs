//! Relation records use named fields, not Serde's positional struct form.

use serde::{Deserialize, Deserializer, de};
use std::{fmt, marker::PhantomData};

pub(super) struct Object<T>(pub(super) T);

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Object<T> {
    fn deserialize<D: Deserializer<'de>>(de: D) -> Result<Self, D::Error> {
        struct Record<T>(PhantomData<T>);
        impl<'de, T: Deserialize<'de>> de::Visitor<'de> for Record<T> {
            type Value = Object<T>;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("an object")
            }

            fn visit_map<A: de::MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
                // Stream the original map so typed decoding still rejects duplicate fields.
                T::deserialize(de::value::MapAccessDeserializer::new(map)).map(Object)
            }
        }
        de.deserialize_map(Record(PhantomData))
    }
}

pub(super) fn object<'de, D: Deserializer<'de>, T: Deserialize<'de>>(de: D) -> Result<T, D::Error> {
    Object::deserialize(de).map(|Object(value)| value)
}

pub(super) fn objects<'de, D: Deserializer<'de>, T: Deserialize<'de>>(de: D) -> Result<Vec<T>, D::Error> {
    Vec::<Object<T>>::deserialize(de).map(|values| values.into_iter().map(|Object(value)| value).collect())
}

pub(super) fn pair<'de, D: Deserializer<'de>, T: Deserialize<'de>>(de: D) -> Result<[T; 2], D::Error> {
    <[Object<T>; 2]>::deserialize(de).map(|values| values.map(|Object(value)| value))
}

pub(super) fn present_object<'de, D: Deserializer<'de>, T: Deserialize<'de>>(de: D) -> Result<Option<T>, D::Error> {
    object(de).map(Some)
}

pub(super) fn nullable_object<'de, D: Deserializer<'de>, T: Deserialize<'de>>(de: D) -> Result<Option<T>, D::Error> {
    Option::<Object<T>>::deserialize(de).map(|value| value.map(|Object(value)| value))
}

pub(super) fn present_nullable_object<'de, D: Deserializer<'de>, T: Deserialize<'de>>(de: D) -> Result<Option<Option<T>>, D::Error> {
    nullable_object(de).map(Some)
}
