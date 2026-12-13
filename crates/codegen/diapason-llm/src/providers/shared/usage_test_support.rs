//! Reads exported usage counters in provider telemetry tests.
use opentelemetry_proto::tonic::{
    common::v1::any_value,
    metrics::v1::{metric::Data, number_data_point},
};

/// Returns the sorted reasons of `diapason.usage.unknown`, each counted once.
pub(crate) fn unknown_usage_reasons(metric: Option<&Data>) -> Vec<&str> {
    let Some(Data::Sum(sum)) = metric else {
        panic!("missing unknown usage counter")
    };
    let mut reasons: Vec<_> = sum
        .data_points
        .iter()
        .map(|point| {
            assert_eq!(point.value, Some(number_data_point::Value::AsInt(1)));
            let reason = point
                .attributes
                .iter()
                .find(|attribute| attribute.key == "reason")
                .and_then(|attribute| attribute.value.as_ref())
                .and_then(|value| value.value.as_ref());
            let Some(any_value::Value::StringValue(reason)) = reason else {
                panic!("unknown usage must name its reason")
            };
            reason.as_str()
        })
        .collect();
    reasons.sort_unstable();
    reasons
}
