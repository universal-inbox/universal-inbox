use std::{
    fmt::{Debug, Display},
    str::FromStr,
};

use pretty_assertions::assert_eq;
use strum::IntoEnumIterator;

pub fn assert_enum_string_forms<E>(expected: &[&str])
where
    E: IntoEnumIterator + Display + FromStr + PartialEq + Debug,
    for<'a> &'a E: Into<&'static str>,
    <E as FromStr>::Err: Debug,
{
    let variants: Vec<E> = E::iter().collect();
    let displayed: Vec<String> = variants.iter().map(ToString::to_string).collect();
    let static_strs: Vec<&'static str> = variants.iter().map(Into::into).collect();
    let parsed: Vec<E> = expected.iter().map(|s| s.parse().unwrap()).collect();

    assert_eq!(displayed, expected);
    assert_eq!(static_strs, expected);
    assert_eq!(parsed, variants);
}
