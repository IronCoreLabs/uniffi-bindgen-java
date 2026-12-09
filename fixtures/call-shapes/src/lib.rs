/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/. */

//! Receiver, argument and return shapes from uniffi-rs's `bindgen-tests` suite that no fixture
//! consumed by this repo exports.

use std::sync::Arc;

uniffi::setup_scaffolding!("call_shapes");

#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum ShapeError {
    #[error("failed")]
    Failed,
}

#[derive(uniffi::Record)]
pub struct UnitRec;

/// The first field takes no bytes on the wire.
#[derive(uniffi::Record)]
pub struct RecWithUnitField {
    pub unit: UnitRec,
    pub a: u8,
}

#[uniffi::export]
fn roundtrip_rec_with_unit_field(rec: RecWithUnitField) -> RecWithUnitField {
    rec
}

#[derive(uniffi::Record)]
pub struct ArgRec {
    pub a: u8,
}

#[derive(uniffi::Enum)]
pub enum ArgEnumNoData {
    A,
    B,
    C,
}

#[derive(uniffi::Enum)]
pub enum ArgEnumWithData {
    A { value: u8, value2: u16 },
    B(String, u32),
    C,
}

#[derive(uniffi::Object)]
pub struct ArgInterface {
    value: u32,
}

#[uniffi::export]
impl ArgInterface {
    #[uniffi::constructor]
    pub fn new(value: u32) -> Self {
        Self { value }
    }

    pub fn get_value(&self) -> u32 {
        self.value
    }
}

fn describe_enum_no_data(value: &ArgEnumNoData) -> &'static str {
    match value {
        ArgEnumNoData::A => "A",
        ArgEnumNoData::B => "B",
        ArgEnumNoData::C => "C",
    }
}

fn describe_enum_with_data(value: &ArgEnumWithData) -> String {
    match value {
        ArgEnumWithData::A { value, value2 } => format!("A({value},{value2})"),
        ArgEnumWithData::B(string, number) => format!("B({string},{number})"),
        ArgEnumWithData::C => "C".to_string(),
    }
}

#[derive(uniffi::Record)]
pub struct ReceiverRec {
    pub value: u8,
}

impl ReceiverRec {
    fn describe(&self) -> String {
        format!("rec({})", self.value)
    }
}

#[derive(uniffi::Enum)]
pub enum ReceiverEnumNoData {
    A,
    B,
}

impl ReceiverEnumNoData {
    fn describe(&self) -> String {
        match self {
            Self::A => "enum_no_data(A)".to_string(),
            Self::B => "enum_no_data(B)".to_string(),
        }
    }
}

#[derive(uniffi::Enum)]
pub enum ReceiverEnumWithData {
    A { value: u8 },
    B(String),
    C,
}

impl ReceiverEnumWithData {
    fn describe(&self) -> String {
        match self {
            Self::A { value } => format!("enum_with_data(A({value}))"),
            Self::B(string) => format!("enum_with_data(B({string}))"),
            Self::C => "enum_with_data(C)".to_string(),
        }
    }
}

#[derive(uniffi::Object)]
pub struct ReceiverInterface {
    value: u8,
}

#[uniffi::export]
impl ReceiverInterface {
    #[uniffi::constructor]
    pub fn new(value: u8) -> Self {
        Self { value }
    }
}

impl ReceiverInterface {
    fn describe(&self) -> String {
        format!("interface({})", self.value)
    }
}

/// `describe_call` takes one argument of each kind, by value and by reference.
macro_rules! export_describe_call {
    ($receiver:ident) => {
        #[uniffi::export]
        impl $receiver {
            #[allow(clippy::too_many_arguments)]
            pub fn describe_call(
                &self,
                number: u8,
                number_ref: &u8,
                string: String,
                string_ref: &str,
                rec: ArgRec,
                rec_ref: &ArgRec,
                enum_no_data: ArgEnumNoData,
                enum_with_data: ArgEnumWithData,
                enum_with_data_ref: &ArgEnumWithData,
                interface: Arc<ArgInterface>,
                interface_ref: &ArgInterface,
            ) -> String {
                [
                    self.describe(),
                    number.to_string(),
                    number_ref.to_string(),
                    string,
                    string_ref.to_string(),
                    format!("rec({})", rec.a),
                    format!("rec({})", rec_ref.a),
                    describe_enum_no_data(&enum_no_data).to_string(),
                    describe_enum_with_data(&enum_with_data),
                    describe_enum_with_data(enum_with_data_ref),
                    format!("interface({})", interface.get_value()),
                    format!("interface({})", interface_ref.get_value()),
                ]
                .join(" ")
            }
        }
    };
}

export_describe_call!(ReceiverRec);
export_describe_call!(ReceiverEnumNoData);
export_describe_call!(ReceiverEnumWithData);
export_describe_call!(ReceiverInterface);

#[uniffi::export]
fn value_of_ref_arc(interface: &Arc<ArgInterface>) -> u32 {
    interface.get_value()
}

#[uniffi::export(with_foreign)]
pub trait Tripler: Send + Sync {
    fn triple(&self, a: u32) -> u32;
}

struct RustTripler;

impl Tripler for RustTripler {
    fn triple(&self, a: u32) -> u32 {
        a * 3
    }
}

#[uniffi::export]
fn make_tripler() -> Arc<dyn Tripler> {
    Arc::new(RustTripler)
}

#[uniffi::export]
fn triple_with_ref_arc(tripler: &Arc<dyn Tripler>, a: u32) -> u32 {
    tripler.triple(a)
}

#[uniffi::export(callback_interface)]
pub trait ValueSource: Send + Sync {
    fn value(&self) -> u32;
}

#[uniffi::export]
fn optional_callback_value(source: Option<Box<dyn ValueSource>>) -> Option<u32> {
    source.map(|source| source.value())
}

/// None of these returns a record.
#[uniffi::export(callback_interface)]
#[async_trait::async_trait]
pub trait AsyncFallible: Send + Sync {
    async fn get_u64(&self, fail: bool) -> Result<u64, ShapeError>;
    async fn get_bool(&self, fail: bool) -> Result<bool, ShapeError>;
    async fn get_string(&self, fail: bool) -> Result<String, ShapeError>;
    async fn get_optional_string(&self, fail: bool) -> Result<Option<String>, ShapeError>;
}

#[uniffi::export]
async fn async_fallible_u64(
    callback: Box<dyn AsyncFallible>,
    fail: bool,
) -> Result<u64, ShapeError> {
    callback.get_u64(fail).await
}

#[uniffi::export]
async fn async_fallible_bool(
    callback: Box<dyn AsyncFallible>,
    fail: bool,
) -> Result<bool, ShapeError> {
    callback.get_bool(fail).await
}

#[uniffi::export]
async fn async_fallible_string(
    callback: Box<dyn AsyncFallible>,
    fail: bool,
) -> Result<String, ShapeError> {
    callback.get_string(fail).await
}

#[uniffi::export]
async fn async_fallible_optional_string(
    callback: Box<dyn AsyncFallible>,
    fail: bool,
) -> Result<Option<String>, ShapeError> {
    callback.get_optional_string(fail).await
}
