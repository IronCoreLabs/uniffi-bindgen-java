use anyhow::{Context, Result};
use askama::Template;
use core::fmt::Debug;
use heck::{ToLowerCamelCase, ToShoutySnakeCase, ToUpperCamelCase};
use once_cell::sync::Lazy;
use serde::{Deserialize, Serialize};
use std::{
    borrow::Borrow,
    collections::{BTreeSet, HashMap, HashSet},
};
use uniffi_bindgen::{interface::*, to_askama_error};

mod callback_interface;
mod compounds;
mod custom;
mod enum_;
mod miscellany;
mod object;
mod primitives;
mod record;
mod variant;

/// Insert a JSpecify `@Nullable` TYPE_USE annotation at the correct position
/// in a (possibly fully-qualified) Java type name.
///
/// Per JLS §9.7.4, TYPE_USE annotations must appear directly before the simple
/// name of the type, not before the package/enclosing-class qualifier:
///   - `java.lang.String`          → `java.lang.@Nullable String`
///   - `UniffiCleaner.Cleanable`   → `UniffiCleaner.@Nullable Cleanable`
///   - `String`                    → `@Nullable String`
///   - `java.util.Map<K, V>`       → `java.util.@Nullable Map<K, V>`
pub(crate) fn nullable_type_label(type_label: &str) -> String {
    const ANNOTATION: &str = "@org.jspecify.annotations.Nullable ";
    // Only look at the portion before any generic '<' to find the right '.'
    let before_generics = type_label.find('<').unwrap_or(type_label.len());
    let prefix = &type_label[..before_generics];
    if let Some(dot_pos) = prefix.rfind('.') {
        format!(
            "{}{}{}",
            &type_label[..dot_pos + 1],
            ANNOTATION,
            &type_label[dot_pos + 1..]
        )
    } else {
        format!("{}{}", ANNOTATION, type_label)
    }
}

pub fn potentially_add_external_package(
    config: &Config,
    ci: &ComponentInterface,
    type_name: &str,
    display_name: String,
) -> String {
    match ci.get_type(type_name) {
        Some(typ) => {
            if ci.is_external(&typ) {
                format!(
                    "{}.{}",
                    config.external_type_package_name(typ.module_path().unwrap(), &display_name),
                    display_name
                )
            } else {
                display_name
            }
        }
        None => display_name,
    }
}

trait CodeType: Debug {
    /// The language specific label used to reference this type. This will be used in
    /// method signatures and property declarations.
    fn type_label(&self, ci: &ComponentInterface, config: &Config) -> String;

    /// The primitive type label if this type is a primitive (int, long, boolean, etc.).
    /// Returns None for non-primitive types.
    fn type_label_primitive(&self) -> Option<String> {
        None
    }

    /// A representation of this type label that can be used as part of another
    /// identifier. e.g. `read_foo()`, or `FooInternals`.
    ///
    /// This is especially useful when creating specialized objects or methods to deal
    /// with this type only.
    fn canonical_name(&self) -> String;

    /// Instance of the FfiConverter
    ///
    /// This is the object that contains the lower, write, lift, and read methods for this type.
    /// Depending on the binding this will either be a singleton or a class with static methods.
    ///
    /// This is the newer way of handling these methods and replaces the lower, write, lift, and
    /// read CodeType methods.
    fn ffi_converter_name(&self) -> String {
        format!("FfiConverter{}", self.canonical_name())
    }

    /// Name of the FfiConverter
    ///
    /// This is the object that contains the lower, write, lift, and read methods for this type.
    /// Depending on the binding this will either be a singleton or a class with static methods.
    ///
    /// This is the newer way of handling these methods and replaces the lower, write, lift, and
    /// read CodeType methods.
    fn ffi_converter_instance(&self, _config: &Config, _ci: &ComponentInterface) -> String {
        format!("{}.INSTANCE", self.ffi_converter_name())
    }

    /// Function to run at startup
    fn initialization_fn(&self) -> Option<String> {
        None
    }
}

// taken from https://docs.oracle.com/javase/specs/ section 3.9
static KEYWORDS: Lazy<HashSet<String>> = Lazy::new(|| {
    let kwlist = vec![
        "abstract",
        "continue",
        "for",
        "new",
        "switch",
        "assert",
        "default",
        "if",
        "package",
        "synchronized",
        "boolean",
        "do",
        "goto",
        "private",
        "this",
        "break",
        "double",
        "implements",
        "protected",
        "throw",
        "byte",
        "else",
        "import",
        "public",
        "throws",
        "case",
        "enum",
        "instanceof",
        "return",
        "transient",
        "catch",
        "extends",
        "int",
        "short",
        "try",
        "char",
        "final",
        "interface",
        "static",
        "void",
        "class",
        "finally",
        "long",
        "strictfp",
        "volatile",
        "const",
        "float",
        "native",
        "super",
        "while",
        "_",
    ];
    HashSet::from_iter(kwlist.into_iter().map(|s| s.to_string()))
});

// config options to customize the generated Java.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct Config {
    pub(super) package_name: Option<String>,
    pub(super) cdylib_name: Option<String>,
    generate_immutable_records: Option<bool>,
    #[serde(default)]
    omit_checksums: bool,
    #[serde(default)]
    custom_types: HashMap<String, CustomTypeConfig>,
    #[serde(default)]
    pub(super) external_packages: HashMap<String, String>,
    #[serde(default)]
    android: bool,
    #[serde(default)]
    nullness_annotations: bool,
    /// Renames for types, fields, methods, variants, and arguments.
    /// Uses dot notation: "OldRecord" = "NewRecord", "OldRecord.field" = "new_field"
    #[serde(default)]
    pub(super) rename: toml::Table,
    /// Types, functions, constructors and methods to leave out of the bindings.
    /// Uses dot notation: "Record", "function", "Object.new", "Object.method"
    #[serde(default)]
    exclude: Vec<String>,
}

impl Config {
    pub fn omit_checksums(&self) -> bool {
        self.omit_checksums
    }

    /// Whether to generate PanamaPort imports for Android compatibility.
    /// When true, post-processes generated code to replace `java.lang.foreign.*` with
    /// PanamaPort's `com.v7878.foreign.*` and `java.lang.invoke.VarHandle` with
    /// `com.v7878.invoke.VarHandle`.
    pub fn android(&self) -> bool {
        self.android
    }

    /// Whether to generate JSpecify `@NullMarked` and `@Nullable` annotations.
    pub fn nullness_annotations(&self) -> bool {
        self.nullness_annotations
    }

    /// Fails when `exclude` names a method of a callback interface or foreign-implementable trait.
    pub(super) fn apply_exclusions(&self, ci: &mut ComponentInterface) -> Result<()> {
        reject_excluded_vtable_methods(ci, &self.exclude)?;
        uniffi_bindgen::interface::apply_exclusions(ci, &self.exclude);
        Ok(())
    }
}

impl Config {
    pub fn package_name(&self) -> String {
        if let Some(package_name) = &self.package_name {
            package_name.clone()
        } else {
            "uniffi".into()
        }
    }

    pub fn cdylib_name(&self) -> String {
        if let Some(cdylib_name) = &self.cdylib_name {
            cdylib_name.clone()
        } else {
            "uniffi".into()
        }
    }

    /// Whether to generate immutable records (`record` instead of `class`)
    pub fn generate_immutable_records(&self) -> bool {
        self.generate_immutable_records.unwrap_or(false)
    }

    // Get the package name for an external type
    pub fn external_type_package_name(&self, module_path: &str, namespace: &str) -> String {
        // config overrides are keyed by the crate name, default fallback is the namespace.
        match self
            .external_packages
            .get(uniffi_meta::crate_name(module_path))
        {
            Some(name) => name.clone(),
            // unreachable in library mode - all deps are in our config with correct namespace.
            None => format!("uniffi.{namespace}"),
        }
    }
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct CustomTypeConfig {
    imports: Option<Vec<String>>,
    type_name: Option<String>,
    into_custom: String, // backcompat alias for lift
    lift: String,
    from_custom: String, // backcompat alias for lower
    lower: String,
}

// functions replace literal "{}" in strings with a specified value.
impl CustomTypeConfig {
    fn lift(&self, name: &str) -> String {
        let converter = if self.lift.is_empty() {
            &self.into_custom
        } else {
            &self.lift
        };
        converter.replace("{}", name)
    }
    fn lower(&self, name: &str) -> String {
        let converter = if self.lower.is_empty() {
            &self.from_custom
        } else {
            &self.lower
        };
        converter.replace("{}", name)
    }
}

/// Askama inlines every `include` into one generated `render_into`, and as of 0.16 the resulting
/// frame overruns the 2 MiB a spawned thread gets by default in unoptimized builds. Rendering on
/// an explicitly sized thread keeps that independent of whatever stack the caller happens to have.
const RENDER_STACK_SIZE: usize = 32 * 1024 * 1024;

/// Each method Java implements for Rust to call, with the name of its trait or callback interface.
fn foreign_implemented_methods(ci: &ComponentInterface) -> impl Iterator<Item = (&str, &Method)> {
    ci.callback_interface_definitions()
        .iter()
        .flat_map(|cbi| cbi.methods().into_iter().map(move |m| (cbi.name(), m)))
        .chain(
            ci.object_definitions()
                .iter()
                .filter(|obj| obj.has_callback_interface())
                .flat_map(|obj| obj.methods().into_iter().map(move |m| (obj.name(), m))),
        )
}

/// `ForeignBytes` is a borrow that only survives one inbound call, so it works for arguments
/// travelling foreign -> Rust and nowhere else. UniFFI nevertheless puts it in the vtable for a
/// foreign-implemented method taking `&[u8]` or `&mut [u8]`, where it would arrive as a pointer
/// the JVM never owned; fail the build rather than emit bindings that read it.
fn reject_borrowed_bytes_in_callbacks(ci: &ComponentInterface) -> Result<()> {
    let offenders = foreign_implemented_methods(ci)
        .filter_map(|(owner, method)| {
            let args = method
                .arguments()
                .iter()
                .filter(|arg| arg.is_borrowed_bytes())
                .map(|arg| arg.name().to_string())
                .collect::<Vec<_>>();
            (!args.is_empty()).then(|| format!("{}.{}: {}", owner, method.name(), args.join(", ")))
        })
        .collect::<Vec<_>>();

    if offenders.is_empty() {
        Ok(())
    } else {
        anyhow::bail!(
            "zero-copy `&[u8]` and `&mut [u8]` are only supported for arguments passed into Rust, \
             but one appears on foreign-implemented method(s): {}. Use `Vec<u8>` for these \
             arguments.",
            offenders.join("; ")
        )
    }
}

/// Rust reads a slot for every method from the vtable Java registers, and `apply_exclusions`
/// would leave the excluded ones out of it.
fn reject_excluded_vtable_methods(ci: &ComponentInterface, exclude: &[String]) -> Result<()> {
    let offenders = exclude
        .iter()
        .filter(|entry| {
            foreign_implemented_methods(ci)
                .any(|(owner, method)| entry.split_once('.') == Some((owner, method.name())))
        })
        .map(String::as_str)
        .collect::<Vec<_>>();

    if offenders.is_empty() {
        Ok(())
    } else {
        anyhow::bail!(
            "`exclude` can't remove a method that Java implements for Rust to call, but it \
             lists: {}. Exclude the whole trait or callback interface instead.",
            offenders.join(", ")
        )
    }
}

// Generate Java bindings for the given ComponentInterface, as a string.
pub fn generate_bindings(config: &Config, ci: &ComponentInterface) -> Result<String> {
    reject_borrowed_bytes_in_callbacks(ci)?;
    std::thread::scope(|scope| {
        std::thread::Builder::new()
            .stack_size(RENDER_STACK_SIZE)
            .spawn_scoped(scope, || render_bindings(config, ci))
            .context("failed to spawn the bindings render thread")?
            .join()
            .map_err(|_| anyhow::anyhow!("the bindings render thread panicked"))?
    })
}

fn render_bindings(config: &Config, ci: &ComponentInterface) -> Result<String> {
    let output = JavaWrapper::new(config.clone(), ci)
        .render()
        .context("failed to render java bindings")?;

    if config.android() {
        // PanamaPort provides the FFM API under a different package prefix.
        // The API surface is identical so a global string replacement is sufficient.
        // `java.lang.invoke.MethodHandle/MethodHandles/MethodType` are available on
        // Android API 26+ and are intentionally left unchanged.
        Ok(output
            .replace("java.lang.foreign.", "com.v7878.foreign.")
            .replace("java.lang.invoke.VarHandle", "com.v7878.invoke.VarHandle"))
    } else {
        Ok(output)
    }
}

#[derive(Template)]
#[template(syntax = "java", escape = "none", path = "wrapper.java")]
pub struct JavaWrapper<'a> {
    config: Config,
    ci: &'a ComponentInterface,
    type_helper_code: String,
}

impl<'a> JavaWrapper<'a> {
    pub fn new(config: Config, ci: &'a ComponentInterface) -> Self {
        let type_helper_code = render_type_helpers(&config, ci).unwrap();
        Self {
            config,
            ci,
            type_helper_code,
        }
    }

    pub fn initialization_fns(&self) -> Vec<String> {
        let local = self
            .ci
            .iter_local_types()
            .map(|t| JavaCodeOracle.find(t))
            .filter_map(|ct| ct.initialization_fn());

        // Also initialize the package of any external type we use, so that the vtables of its
        // callback interfaces are registered (mozilla/uniffi-rs#2343).
        let external = self
            .ci
            .iter_external_types()
            .filter_map(|t| t.module_path())
            .map(|module_path| {
                let namespace = self.ci.namespace_for_module_path(module_path).unwrap();
                let package = self
                    .config
                    .external_type_package_name(module_path, namespace);
                format!("{package}.UniffiInitializer.ensureInitialized")
            })
            // Collect into a btree set to de-dup and order
            .collect::<BTreeSet<_>>();
        local.chain(external).collect()
    }

    pub fn verifies_checksums(&self) -> bool {
        !(self.config.omit_checksums() || self.ci.skip_checksum_checks)
    }

    /// Get the namespace class name, avoiding collisions with type names.
    /// If the namespace name (after camelCase conversion) collides with any type,
    /// append "Lib" suffix repeatedly until there's no collision.
    pub fn namespace_class_name(&self) -> String {
        let base_name = JavaCodeOracle.class_name(self.ci, self.ci.namespace());

        // Collect all type names for collision checking
        let type_names: HashSet<String> = self
            .ci
            .iter_local_types()
            .map(|t| JavaCodeOracle.find(t).type_label(self.ci, &self.config))
            .collect();

        // Keep adding "Lib" suffix until there's no collision
        let mut candidate = base_name;
        while type_names.contains(&candidate) {
            candidate = format!("{}Lib", candidate);
        }
        candidate
    }
}

/// Renders the fixed helper classes and the runtime support shared by all types.
#[derive(Template)]
#[template(syntax = "java", escape = "none", path = "Types.java")]
pub struct TypeRenderer<'a> {
    config: &'a Config,
    ci: &'a ComponentInterface,
}

/// Askama inlines an `include` into the including template's `render_into`, so a single template
/// covering every type compiles into one function large enough to dominate this crate's build:
/// roughly 10 GB of rustc memory and 110s, against 380 MB and 1s for everything else combined.
/// Giving each type its own template keeps those functions small.
///
/// There is a companion match in [`JavaCodeOracle::create_code_type`]; both need an arm when a
/// type is added.
fn render_type_helpers(config: &Config, ci: &ComponentInterface) -> Result<String> {
    let mut out = TypeRenderer { config, ci }
        .render()
        .context("failed to render shared type helpers")?;
    for type_ in ci
        .iter_local_types()
        .filter(|t| !wraps_excluded_type(ci, t))
    {
        out.push_str(&render_one_type(type_, config, ci)?);
    }
    for type_ in ci.iter_external_types() {
        let name = type_
            .name()
            .ok_or_else(|| anyhow::anyhow!("external type {type_:?} has no name"))?;
        let module_path = type_
            .module_path()
            .ok_or_else(|| anyhow::anyhow!("external type {type_:?} has no module path"))?;
        out.push_str(
            &ExternalTypeRenderer {
                config,
                ci,
                name,
                module_path,
            }
            .render()
            .with_context(|| format!("failed to render external type {name}"))?,
        );
    }
    Ok(out)
}

/// `apply_exclusions` drops an excluded type from the universe and leaves the `Option`s and
/// collections of it behind.
fn wraps_excluded_type(ci: &ComponentInterface, type_: &Type) -> bool {
    // `ci.get_type` is keyed by pre-rename names, so it can't tell excluded from renamed.
    type_.iter_nested_types().any(|t| {
        !ci.is_external(t)
            && match t {
                Type::Record { name, .. } => ci.get_record_definition(name).is_none(),
                Type::Enum { name, .. } => ci.get_enum_definition(name).is_none(),
                Type::Object { name, .. } => ci.get_object_definition(name).is_none(),
                Type::CallbackInterface { name, .. } => {
                    ci.get_callback_interface_definition(name).is_none()
                }
                _ => false,
            }
    })
}

/// Whether `type_` appears anywhere in `ci` in a hashed position: as a `Set` element or `Map`
/// key, or nested under one along the `Sequence`/`Optional` spine. See [`compounds::Hashed`].
fn used_in_hashed_position(ci: &ComponentInterface, type_: &Type) -> bool {
    fn on_spine(root: &Type, target: &Type) -> bool {
        root == target
            || match root {
                Type::Sequence { inner_type } | Type::Optional { inner_type } => {
                    on_spine(inner_type, target)
                }
                _ => false,
            }
    }
    ci.iter_local_types()
        .chain(ci.iter_external_types())
        .any(|t| match t {
            Type::Set { inner_type } => on_spine(inner_type, type_),
            Type::Map { key_type, .. } => on_spine(key_type, type_),
            _ => false,
        })
}

/// Whether some type in `ci` already renders a converter with this canonical name. The
/// [`compounds::Hashed`] `bytes` aliasing can make a hashed variant coincide with a plain
/// converter; emitting both would duplicate the class.
fn universe_has_canonical(ci: &ComponentInterface, canonical: &str) -> bool {
    ci.iter_local_types()
        .chain(ci.iter_external_types())
        .any(|t| JavaCodeOracle.find(t).canonical_name() == canonical)
}

/// The hashed converter variant for `type_`, rendered if a hashed position anywhere in `ci`
/// needs it and no plain converter already has its name. Empty otherwise.
fn render_hashed_variant(type_: &Type, config: &Config, ci: &ComponentInterface) -> Result<String> {
    if !compounds::needs_hashed_rendering(type_) || !used_in_hashed_position(ci, type_) {
        return Ok(String::new());
    }
    let hashed = compounds::Hashed(type_).as_codetype();
    if universe_has_canonical(ci, &hashed.canonical_name()) {
        return Ok(String::new());
    }
    let ffi_converter_name = hashed.ffi_converter_name();
    match type_ {
        Type::Sequence { inner_type } => SequenceTypeRenderer {
            config,
            ci,
            ffi_converter_name,
            inner_type: compounds::Hashed(inner_type),
        }
        .render(),
        Type::Optional { inner_type } => OptionalTypeRenderer {
            config,
            ci,
            ffi_converter_name,
            inner_type: compounds::Hashed(inner_type),
        }
        .render(),
        Type::Bytes => SequenceTypeRenderer {
            config,
            ci,
            ffi_converter_name,
            inner_type: Type::Int8,
        }
        .render(),
        _ => unreachable!("needs_hashed_rendering matches only Sequence, Optional, and Bytes"),
    }
    .map_err(Into::into)
}

fn render_one_type(type_: &Type, config: &Config, ci: &ComponentInterface) -> Result<String> {
    let type_name = JavaCodeOracle.find(type_).type_label(ci, config);
    let ffi_converter_name = JavaCodeOracle.find(type_).ffi_converter_name();
    let contains_object_references = ci.item_contains_object_references(type_);

    let rendered = match type_ {
        Type::Boolean => BooleanHelperRenderer { config }.render(),
        Type::Bytes => ByteArrayHelperRenderer { config }.render(),
        Type::Duration => DurationHelperRenderer { config }.render(),
        Type::String => StringHelperRenderer { config }.render(),
        Type::Timestamp => TimestampHelperRenderer { config }.render(),
        Type::Int8 | Type::UInt8 => Int8HelperRenderer { config }.render(),
        Type::Int16 | Type::UInt16 => Int16HelperRenderer { config }.render(),
        Type::Int32 | Type::UInt32 => Int32HelperRenderer { config }.render(),
        Type::Int64 | Type::UInt64 => Int64HelperRenderer { config }.render(),
        Type::Float32 => Float32HelperRenderer { config }.render(),
        Type::Float64 => Float64HelperRenderer { config }.render(),

        Type::CallbackInterface { name, .. } => CallbackInterfaceTypeRenderer {
            config,
            ci,
            ffi_converter_name,
            name: name.clone(),
            cbi: ci
                .get_callback_interface_definition(name)
                .ok_or_else(|| anyhow::anyhow!("callback interface not found: {name}"))?,
        }
        .render(),

        Type::Custom { name, builtin, .. } => {
            if ci.is_external(type_) {
                Ok(String::new())
            } else {
                CustomTypeRenderer {
                    config,
                    ci,
                    type_name,
                    ffi_converter_name,
                    name: name.clone(),
                    builtin,
                }
                .render()
            }
        }

        Type::Enum { name, .. } => {
            let e = ci
                .get_enum_definition(name)
                .ok_or_else(|| anyhow::anyhow!("enum not found: {name}"))?;
            if ci.is_name_used_as_error(name) {
                ErrorTypeRenderer {
                    config,
                    ci,
                    type_,
                    contains_object_references,
                    e,
                }
                .render()
            } else {
                EnumTypeRenderer {
                    config,
                    ci,
                    type_name,
                    contains_object_references,
                    e,
                }
                .render()
            }
        }

        Type::Map {
            key_type,
            value_type,
        } => MapTypeRenderer {
            config,
            ci,
            ffi_converter_name,
            key_type: compounds::Hashed(key_type),
            value_type,
        }
        .render(),

        Type::Optional { inner_type } => OptionalTypeRenderer {
            config,
            ci,
            ffi_converter_name,
            inner_type,
        }
        .render(),

        Type::Object { name, .. } => ObjectTypeRenderer {
            config,
            ci,
            type_name,
            ffi_converter_instance: JavaCodeOracle
                .find(type_)
                .ffi_converter_instance(config, ci),
            name: name.clone(),
            obj: ci
                .get_object_definition(name)
                .ok_or_else(|| anyhow::anyhow!("object not found: {name}"))?,
            is_error: ci.is_name_used_as_error(name),
        }
        .render(),

        Type::Record { name, .. } => RecordTypeRenderer {
            config,
            ci,
            type_name,
            contains_object_references,
            name,
        }
        .render(),

        Type::Sequence { inner_type } => match inner_type.as_ref() {
            Type::Int16 | Type::UInt16 => Int16ArrayHelperRenderer { config }.render(),
            Type::Int32 | Type::UInt32 => Int32ArrayHelperRenderer { config }.render(),
            Type::Int64 | Type::UInt64 => Int64ArrayHelperRenderer { config }.render(),
            Type::Float32 => Float32ArrayHelperRenderer { config }.render(),
            Type::Float64 => Float64ArrayHelperRenderer { config }.render(),
            Type::Boolean => BooleanArrayHelperRenderer { config }.render(),
            _ => SequenceTypeRenderer {
                config,
                ci,
                ffi_converter_name,
                inner_type,
            }
            .render(),
        },

        Type::Set { inner_type } => SetTypeRenderer {
            config,
            ci,
            ffi_converter_name,
            inner_type: compounds::Hashed(inner_type),
        }
        .render(),

        Type::Box { .. } => Ok(String::new()),
    };

    let rendered = rendered.with_context(|| format!("failed to render type {type_:?}"))?;
    Ok(rendered + &render_hashed_variant(type_, config, ci)?)
}

/// Templates whose only input is the package name.
macro_rules! simple_type_renderer {
    ($($name:ident => $path:literal),* $(,)?) => {$(
        #[derive(Template)]
        #[template(syntax = "java", escape = "none", path = $path)]
        struct $name<'a> {
            config: &'a Config,
        }
    )*};
}

simple_type_renderer! {
    BooleanHelperRenderer => "BooleanHelper.java",
    ByteArrayHelperRenderer => "ByteArrayHelper.java",
    DurationHelperRenderer => "DurationHelper.java",
    StringHelperRenderer => "StringHelper.java",
    TimestampHelperRenderer => "TimestampHelper.java",
    Int8HelperRenderer => "Int8Helper.java",
    Int16HelperRenderer => "Int16Helper.java",
    Int32HelperRenderer => "Int32Helper.java",
    Int64HelperRenderer => "Int64Helper.java",
    Float32HelperRenderer => "Float32Helper.java",
    Float64HelperRenderer => "Float64Helper.java",
    Int16ArrayHelperRenderer => "Int16ArrayHelper.java",
    Int32ArrayHelperRenderer => "Int32ArrayHelper.java",
    Int64ArrayHelperRenderer => "Int64ArrayHelper.java",
    Float32ArrayHelperRenderer => "Float32ArrayHelper.java",
    Float64ArrayHelperRenderer => "Float64ArrayHelper.java",
    BooleanArrayHelperRenderer => "BooleanArrayHelper.java",
}

#[derive(Template)]
#[template(
    syntax = "java",
    escape = "none",
    path = "CallbackInterfaceTemplate.java"
)]
struct CallbackInterfaceTypeRenderer<'a> {
    config: &'a Config,
    ci: &'a ComponentInterface,
    ffi_converter_name: String,
    // Used by the nested CallbackInterfaceImpl.java
    name: String,
    cbi: &'a CallbackInterface,
}

#[derive(Template)]
#[template(syntax = "java", escape = "none", path = "CustomTypeTemplate.java")]
struct CustomTypeRenderer<'a> {
    config: &'a Config,
    ci: &'a ComponentInterface,
    type_name: String,
    ffi_converter_name: String,
    name: String,
    builtin: &'a Type,
}

#[derive(Template)]
#[template(syntax = "java", escape = "none", path = "EnumTemplate.java")]
struct EnumTypeRenderer<'a> {
    config: &'a Config,
    ci: &'a ComponentInterface,
    type_name: String,
    contains_object_references: bool,
    e: &'a uniffi_bindgen::interface::Enum,
}

#[derive(Template)]
#[template(syntax = "java", escape = "none", path = "ErrorTemplate.java")]
struct ErrorTypeRenderer<'a> {
    config: &'a Config,
    ci: &'a ComponentInterface,
    type_: &'a Type,
    contains_object_references: bool,
    e: &'a uniffi_bindgen::interface::Enum,
}

#[derive(Template)]
#[template(syntax = "java", escape = "none", path = "MapTemplate.java")]
struct MapTypeRenderer<'a> {
    config: &'a Config,
    ci: &'a ComponentInterface,
    ffi_converter_name: String,
    key_type: compounds::Hashed<'a>,
    value_type: &'a Type,
}

#[derive(Template)]
#[template(syntax = "java", escape = "none", path = "OptionalTemplate.java")]
struct OptionalTypeRenderer<'a, T: AsCodeType> {
    config: &'a Config,
    ci: &'a ComponentInterface,
    ffi_converter_name: String,
    inner_type: T,
}

#[derive(Template)]
#[template(syntax = "java", escape = "none", path = "ObjectTemplate.java")]
struct ObjectTypeRenderer<'a> {
    config: &'a Config,
    ci: &'a ComponentInterface,
    type_name: String,
    ffi_converter_instance: String,
    // Used by the nested CallbackInterfaceImpl.java
    name: String,
    obj: &'a Object,
    is_error: bool,
}

#[derive(Template)]
#[template(syntax = "java", escape = "none", path = "RecordTemplate.java")]
struct RecordTypeRenderer<'a> {
    config: &'a Config,
    ci: &'a ComponentInterface,
    type_name: String,
    contains_object_references: bool,
    name: &'a str,
}

#[derive(Template)]
#[template(syntax = "java", escape = "none", path = "SequenceTemplate.java")]
struct SequenceTypeRenderer<'a, T: AsCodeType> {
    config: &'a Config,
    ci: &'a ComponentInterface,
    ffi_converter_name: String,
    inner_type: T,
}

#[derive(Template)]
#[template(syntax = "java", escape = "none", path = "SetTemplate.java")]
struct SetTypeRenderer<'a> {
    config: &'a Config,
    ci: &'a ComponentInterface,
    ffi_converter_name: String,
    inner_type: compounds::Hashed<'a>,
}

#[derive(Template)]
#[template(syntax = "java", escape = "none", path = "ExternalTypeTemplate.java")]
struct ExternalTypeRenderer<'a> {
    config: &'a Config,
    ci: &'a ComponentInterface,
    name: &'a str,
    module_path: &'a str,
}

impl ExternalTypeRenderer<'_> {
    // Used by ExternalTypeTemplate.java
    fn external_type_package_name(&self, module_path: &str, namespace: &str) -> String {
        self.config
            .external_type_package_name(module_path, namespace)
    }
}

fn fixup_keyword(name: String) -> String {
    if KEYWORDS.contains(&name) {
        format!("_{name}")
    } else {
        name
    }
}

#[derive(Clone)]
pub struct JavaCodeOracle;

impl JavaCodeOracle {
    fn find(&self, type_: &Type) -> Box<dyn CodeType> {
        type_.clone().as_type().as_codetype()
    }

    /// Get the idiomatic Java rendering of a class name (for enums, records, errors, etc).
    fn class_name(&self, ci: &ComponentInterface, nm: &str) -> String {
        let name = nm.to_string().to_upper_camel_case();
        // fixup errors.
        fixup_keyword(if ci.is_name_used_as_error(nm) {
            self.convert_error_suffix(&name)
        } else {
            name
        })
    }

    fn convert_error_suffix(&self, nm: &str) -> String {
        match nm.strip_suffix("Error") {
            Some(stripped) if !stripped.is_empty() => format!("{stripped}Exception"),
            _ => nm.to_string(),
        }
    }

    /// Get the idiomatic Java rendering of a function name.
    fn fn_name(&self, nm: &str) -> String {
        fixup_keyword(nm.to_string().to_lower_camel_case())
    }

    /// Get the idiomatic Java rendering of a variable name.
    ///
    /// Output is `[a-z][A-Za-z0-9]*`, or `_` followed by a Java keyword. Templates rely on this:
    /// a generated local named `_x` with `x` not a keyword can never equal a user's argument name.
    pub fn var_name(&self, nm: &str) -> String {
        fixup_keyword(self.var_name_raw(nm))
    }

    /// `var_name` without the reserved word alteration.  Useful for struct field names.
    pub fn var_name_raw(&self, nm: &str) -> String {
        nm.to_string().to_lower_camel_case()
    }

    /// Get the idiomatic setter name for a variable.
    pub fn setter(&self, nm: &str) -> String {
        format!("set{}", fixup_keyword(nm.to_string().to_upper_camel_case()))
    }

    /// Get the idiomatic Java rendering of an individual enum variant.
    fn enum_variant_name(&self, nm: &str) -> String {
        nm.to_string().to_shouty_snake_case()
    }

    /// Get the idiomatic Java rendering of an FFI callback function name
    fn ffi_callback_name(&self, nm: &str) -> String {
        format!("Uniffi{}", nm.to_upper_camel_case())
    }

    /// Get the idiomatic Java rendering of an FFI struct name
    fn ffi_struct_name(&self, nm: &str) -> String {
        format!("Uniffi{}", nm.to_upper_camel_case())
    }

    /// FFI type label for use in method signatures and MethodHandle wrapper methods.
    /// In FFM, primitives stay as primitives, everything else is MemorySegment
    /// (except Handle/RustArcPtr which are long).
    fn ffi_type_label(
        &self,
        ffi_type: &FfiType,
        _config: &Config,
        _ci: &ComponentInterface,
    ) -> String {
        match ffi_type {
            // Note that unsigned values in Java don't have true native support. Signed primitives
            // can contain unsigned values and there are methods like `Integer.compareUnsigned`
            // that respect the unsigned value, but knowledge outside the type system is required.
            // TODO(java): improve callers knowledge of what contains an unsigned value
            FfiType::Int8 | FfiType::UInt8 => "byte".to_string(),
            FfiType::Int16 | FfiType::UInt16 => "short".to_string(),
            FfiType::Int32 | FfiType::UInt32 => "int".to_string(),
            FfiType::Int64 | FfiType::UInt64 => "long".to_string(),
            FfiType::Float32 => "float".to_string(),
            FfiType::Float64 => "double".to_string(),
            FfiType::Handle => "long".to_string(),
            // In FFM, all struct types, buffers, pointers, and callbacks are MemorySegment
            FfiType::RustBuffer(_)
            | FfiType::RustCallStatus
            | FfiType::ForeignBytes
            | FfiType::Callback(_)
            | FfiType::Struct(_)
            | FfiType::VoidPointer
            | FfiType::Reference(_)
            | FfiType::MutReference(_) => "java.lang.foreign.MemorySegment".to_string(),
        }
    }

    /// FFI type label using boxed types for use in generic contexts (e.g. FfiConverter<T, Long>).
    /// Java generics don't accept primitives.
    fn ffi_type_label_boxed(&self, ffi_type: &FfiType) -> String {
        match ffi_type {
            FfiType::Int8 | FfiType::UInt8 => "java.lang.Byte".to_string(),
            FfiType::Int16 | FfiType::UInt16 => "java.lang.Short".to_string(),
            FfiType::Int32 | FfiType::UInt32 => "java.lang.Integer".to_string(),
            FfiType::Int64 | FfiType::UInt64 => "java.lang.Long".to_string(),
            FfiType::Float32 => "java.lang.Float".to_string(),
            FfiType::Float64 => "java.lang.Double".to_string(),
            FfiType::Handle => "java.lang.Long".to_string(),
            _ => "java.lang.foreign.MemorySegment".to_string(),
        }
    }

    /// Maps FfiType to ValueLayout constant for FunctionDescriptor construction
    fn ffi_value_layout(&self, ffi_type: &FfiType) -> String {
        match ffi_type {
            FfiType::Int8 | FfiType::UInt8 => "java.lang.foreign.ValueLayout.JAVA_BYTE".to_string(),
            FfiType::Int16 | FfiType::UInt16 => {
                "java.lang.foreign.ValueLayout.JAVA_SHORT".to_string()
            }
            FfiType::Int32 | FfiType::UInt32 => {
                "java.lang.foreign.ValueLayout.JAVA_INT".to_string()
            }
            FfiType::Int64 | FfiType::UInt64 => {
                "java.lang.foreign.ValueLayout.JAVA_LONG".to_string()
            }
            FfiType::Float32 => "java.lang.foreign.ValueLayout.JAVA_FLOAT".to_string(),
            FfiType::Float64 => "java.lang.foreign.ValueLayout.JAVA_DOUBLE".to_string(),
            FfiType::Handle => "java.lang.foreign.ValueLayout.JAVA_LONG".to_string(),
            FfiType::RustBuffer(_) => "RustBuffer.LAYOUT".to_string(),
            // RustCallStatus is passed as a pointer in the C ABI
            FfiType::RustCallStatus => "java.lang.foreign.ValueLayout.ADDRESS".to_string(),
            FfiType::ForeignBytes => "ForeignBytes.LAYOUT".to_string(),
            FfiType::Struct(name) => format!("{}.LAYOUT", self.ffi_struct_name(name)),
            FfiType::Callback(_)
            | FfiType::VoidPointer
            | FfiType::Reference(_)
            | FfiType::MutReference(_) => "java.lang.foreign.ValueLayout.ADDRESS".to_string(),
        }
    }

    /// Returns the alignment requirement (in bytes) for an FFI type
    fn ffi_type_alignment(&self, ffi_type: &FfiType) -> usize {
        match ffi_type {
            FfiType::Int8 | FfiType::UInt8 => 1,
            FfiType::Int16 | FfiType::UInt16 => 2,
            FfiType::Int32 | FfiType::UInt32 | FfiType::Float32 => 4,
            FfiType::Int64 | FfiType::UInt64 | FfiType::Float64 | FfiType::Handle => 8,
            // Pointers are pointer-aligned (8 bytes on 64-bit)
            FfiType::Callback(_)
            | FfiType::VoidPointer
            | FfiType::Reference(_)
            | FfiType::MutReference(_) => 8,
            // Structs: alignment is the max alignment of their fields.
            // RustBuffer has JAVA_LONG (8) as first field → 8-byte aligned
            // RustCallStatus starts with JAVA_BYTE but contains RustBuffer → 8-byte aligned
            // ForeignBytes starts with JAVA_INT → but contains ADDRESS → 8-byte aligned
            FfiType::RustBuffer(_)
            | FfiType::RustCallStatus
            | FfiType::ForeignBytes
            | FfiType::Struct(_) => 8,
        }
    }

    /// Returns the size (in bytes) for an FFI type
    fn ffi_type_size(&self, ffi_type: &FfiType) -> usize {
        match ffi_type {
            FfiType::Int8 | FfiType::UInt8 => 1,
            FfiType::Int16 | FfiType::UInt16 => 2,
            FfiType::Int32 | FfiType::UInt32 | FfiType::Float32 => 4,
            FfiType::Int64 | FfiType::UInt64 | FfiType::Float64 | FfiType::Handle => 8,
            FfiType::Callback(_)
            | FfiType::VoidPointer
            | FfiType::Reference(_)
            | FfiType::MutReference(_) => 8,
            // Struct sizes: these are hardcoded based on their layouts
            FfiType::RustBuffer(_) => 24,  // long + long + pointer
            FfiType::RustCallStatus => 32, // byte + 7 pad + RustBuffer(24)
            FfiType::ForeignBytes => 16,   // int + 4 pad + pointer
            FfiType::Struct(_) => 0,       // unknown at codegen time, handled by LAYOUT
        }
    }

    /// Maps FfiType to layout for use as a struct field in StructLayout definitions.
    /// Unlike ffi_value_layout (for FunctionDescriptors), embedded structs use their
    /// full LAYOUT here rather than ADDRESS.
    fn ffi_struct_field_layout(&self, ffi_type: &FfiType) -> String {
        match ffi_type {
            FfiType::RustBuffer(_) => "RustBuffer.LAYOUT".to_string(),
            FfiType::RustCallStatus => "UniffiRustCallStatus.LAYOUT".to_string(),
            FfiType::ForeignBytes => "ForeignBytes.LAYOUT".to_string(),
            FfiType::Struct(name) => format!("{}.LAYOUT", self.ffi_struct_name(name)),
            _ => self.ffi_value_layout(ffi_type),
        }
    }

    /// Maps FfiType to UNALIGNED ValueLayout for struct field access
    fn ffi_value_layout_unaligned(&self, ffi_type: &FfiType) -> String {
        match ffi_type {
            FfiType::Int8 | FfiType::UInt8 => "java.lang.foreign.ValueLayout.JAVA_BYTE".to_string(), // byte has no alignment
            FfiType::Int16 | FfiType::UInt16 => {
                "java.lang.foreign.ValueLayout.JAVA_SHORT_UNALIGNED".to_string()
            }
            FfiType::Int32 | FfiType::UInt32 => {
                "java.lang.foreign.ValueLayout.JAVA_INT_UNALIGNED".to_string()
            }
            FfiType::Int64 | FfiType::UInt64 => {
                "java.lang.foreign.ValueLayout.JAVA_LONG_UNALIGNED".to_string()
            }
            FfiType::Float32 => "java.lang.foreign.ValueLayout.JAVA_FLOAT_UNALIGNED".to_string(),
            FfiType::Float64 => "java.lang.foreign.ValueLayout.JAVA_DOUBLE_UNALIGNED".to_string(),
            FfiType::Handle => "java.lang.foreign.ValueLayout.JAVA_LONG_UNALIGNED".to_string(),
            FfiType::Callback(_)
            | FfiType::VoidPointer
            | FfiType::Reference(_)
            | FfiType::MutReference(_) => {
                "java.lang.foreign.ValueLayout.ADDRESS_UNALIGNED".to_string()
            }
            // Structs use slice-based access, not ValueLayout access
            _ => self.ffi_value_layout(ffi_type),
        }
    }

    /// Cast prefix needed for invokeExact() return values
    fn ffi_invoke_exact_cast(&self, ffi_type: &FfiType) -> String {
        match ffi_type {
            FfiType::Int8 | FfiType::UInt8 => "(byte) ".to_string(),
            FfiType::Int16 | FfiType::UInt16 => "(short) ".to_string(),
            FfiType::Int32 | FfiType::UInt32 => "(int) ".to_string(),
            FfiType::Int64 | FfiType::UInt64 => "(long) ".to_string(),
            FfiType::Float32 => "(float) ".to_string(),
            FfiType::Float64 => "(double) ".to_string(),
            FfiType::Handle => "(long) ".to_string(),
            FfiType::RustBuffer(_)
            | FfiType::RustCallStatus
            | FfiType::ForeignBytes
            | FfiType::Callback(_)
            | FfiType::Struct(_)
            | FfiType::VoidPointer
            | FfiType::Reference(_)
            | FfiType::MutReference(_) => "(java.lang.foreign.MemorySegment) ".to_string(),
        }
    }

    /// Returns true if the FFI type is a struct that requires a SegmentAllocator
    /// as the first argument to invokeExact() for downcall handles
    fn ffi_type_is_struct(&self, ffi_type: &FfiType) -> bool {
        // RustCallStatus is passed as a pointer, not by value, so it doesn't need SegmentAllocator
        matches!(
            ffi_type,
            FfiType::RustBuffer(_) | FfiType::ForeignBytes | FfiType::Struct(_)
        )
    }

    /// Returns true if this FFI type is an embedded struct inside another struct
    /// (uses slice-based access rather than primitive get/set)
    fn ffi_type_is_embedded_struct(&self, ffi_type: &FfiType) -> bool {
        matches!(
            ffi_type,
            FfiType::RustBuffer(_)
                | FfiType::RustCallStatus
                | FfiType::ForeignBytes
                | FfiType::Struct(_)
        )
    }

    /// Get the struct class name for an FfiType::Struct
    fn ffi_struct_type_name(&self, ffi_type: &FfiType) -> String {
        match ffi_type {
            FfiType::Struct(name) => self.ffi_struct_name(name),
            FfiType::RustBuffer(_) => "RustBuffer".to_string(),
            FfiType::RustCallStatus => "UniffiRustCallStatus".to_string(),
            FfiType::ForeignBytes => "ForeignBytes".to_string(),
            _ => panic!("ffi_struct_type_name called on non-struct type: {ffi_type:?}"),
        }
    }

    /// Get the name of the interface and class name for an object.
    ///
    /// If we support callback interfaces, the interface name is the object name, and the class name is derived from that.
    /// Otherwise, the class name is the object name and the interface name is derived from that.
    ///
    /// This split determines what types `FfiConverter.lower()` inputs.  If we support callback
    /// interfaces, `lower` must lower anything that implements the interface.  If not, then lower
    /// only lowers the concrete class.
    fn object_names(&self, ci: &ComponentInterface, obj: &Object) -> (String, String) {
        let class_name = self.class_name(ci, obj.name());
        if obj.has_callback_interface() {
            let impl_name = format!("{class_name}Impl");
            (class_name, impl_name)
        } else {
            (format!("{class_name}Interface"), class_name)
        }
    }
}

trait AsCodeType {
    fn as_codetype(&self) -> Box<dyn CodeType>;
}

// Workaround for the possibility of upstream additions of AsType breaking compilation
// Downside to this is new types need to be manually added
impl AsCodeType for Type {
    fn as_codetype(&self) -> Box<dyn CodeType> {
        // Map `Type` instances to a `Box<dyn CodeType>` for that type.
        //
        // There is a companion match in `templates/Types.java` which performs a similar function for the
        // template code.
        //
        //   - When adding additional types here, make sure to also add a match arm to the `Types.java` template.
        //   - To keep things manageable, let's try to limit ourselves to these 2 mega-matches
        match self.as_type() {
            Type::UInt8 | Type::Int8 => Box::new(primitives::Int8CodeType),
            Type::UInt16 | Type::Int16 => Box::new(primitives::Int16CodeType),
            Type::UInt32 | Type::Int32 => Box::new(primitives::Int32CodeType),
            Type::UInt64 | Type::Int64 => Box::new(primitives::Int64CodeType),
            Type::Float32 => Box::new(primitives::Float32CodeType),
            Type::Float64 => Box::new(primitives::Float64CodeType),
            Type::Boolean => Box::new(primitives::BooleanCodeType),
            Type::String => Box::new(primitives::StringCodeType),
            Type::Bytes => Box::new(primitives::BytesCodeType),

            Type::Timestamp => Box::new(miscellany::TimestampCodeType),
            Type::Duration => Box::new(miscellany::DurationCodeType),

            Type::Enum { name, .. } => Box::new(enum_::EnumCodeType::new(name.clone())),
            Type::Object { name, imp, .. } => {
                Box::new(object::ObjectCodeType::new(name.clone(), imp))
            }
            Type::Record { name, .. } => Box::new(record::RecordCodeType::new(name.clone())),
            Type::CallbackInterface { name, .. } => Box::new(
                callback_interface::CallbackInterfaceCodeType::new(name.clone()),
            ),
            Type::Optional { inner_type } => {
                Box::new(compounds::OptionalCodeType::new((*inner_type).clone()))
            }
            Type::Sequence { inner_type } => {
                match compounds::primitive_array_code_type(&inner_type) {
                    Some(array_type) => array_type,
                    None => Box::new(compounds::SequenceCodeType::new((*inner_type).clone())),
                }
            }
            Type::Set { inner_type } => {
                Box::new(compounds::SetCodeType::new((*inner_type).clone()))
            }
            Type::Map {
                key_type,
                value_type,
            } => Box::new(compounds::MapCodeType::new(
                (*key_type).clone(),
                (*value_type).clone(),
            )),
            Type::Custom { name, .. } => Box::new(custom::CustomCodeType::new(name.clone())),
            // `Box<T>` only exists for scaffolding; it's transparent to the bindings.
            Type::Box { inner_type } => inner_type.as_codetype(),
        }
    }
}
impl AsCodeType for &'_ Type {
    fn as_codetype(&self) -> Box<dyn CodeType> {
        (*self).as_codetype()
    }
}
impl AsCodeType for &&'_ Type {
    fn as_codetype(&self) -> Box<dyn CodeType> {
        (**self).as_codetype()
    }
}
impl AsCodeType for &'_ Field {
    fn as_codetype(&self) -> Box<dyn CodeType> {
        self.as_type().as_codetype()
    }
}
impl AsCodeType for &'_ uniffi_bindgen::interface::Enum {
    fn as_codetype(&self) -> Box<dyn CodeType> {
        self.as_type().as_codetype()
    }
}
impl AsCodeType for &'_ uniffi_bindgen::interface::Object {
    fn as_codetype(&self) -> Box<dyn CodeType> {
        self.as_type().as_codetype()
    }
}
impl AsCodeType for &'_ Box<uniffi_meta::Type> {
    fn as_codetype(&self) -> Box<dyn CodeType> {
        self.as_type().as_codetype()
    }
}
impl AsCodeType for &'_ Argument {
    fn as_codetype(&self) -> Box<dyn CodeType> {
        self.as_type().as_codetype()
    }
}
impl AsCodeType for &'_ uniffi_bindgen::interface::Record {
    fn as_codetype(&self) -> Box<dyn CodeType> {
        self.as_type().as_codetype()
    }
}
impl AsCodeType for &'_ uniffi_bindgen::interface::CallbackInterface {
    fn as_codetype(&self) -> Box<dyn CodeType> {
        self.as_type().as_codetype()
    }
}

mod filters {
    #![allow(unused_variables)]
    use super::*;
    use uniffi_meta::AsType;

    // Askama passes a Values parameter to every filter, hence the unused `_v` throughout.

    #[askama::filter_fn]
    pub(super) fn ffi_type(
        type_: &impl AsType,
        _v: &dyn askama::Values,
    ) -> Result<FfiType, askama::Error> {
        Ok(type_.as_type().into())
    }

    #[askama::filter_fn]
    pub(super) fn type_name(
        as_ct: &impl AsCodeType,
        _v: &dyn askama::Values,
        ci: &ComponentInterface,
        config: &Config,
    ) -> Result<String, askama::Error> {
        Ok(as_ct.as_codetype().type_label(ci, config))
    }

    /// Generate a fully qualified type name including the package.
    /// This is needed for enum variant fields to avoid naming collisions
    /// when a variant field type has the same name as the enum itself.
    #[askama::filter_fn]
    pub(super) fn qualified_type_name<T>(
        as_type: &T,
        _v: &dyn askama::Values,
        ci: &ComponentInterface,
        config: &Config,
    ) -> Result<String, askama::Error>
    where
        T: AsCodeType + AsType,
    {
        fully_qualified_type_label(&as_type.as_type(), ci, config)
            .map_err(|e| askama::Error::Custom(e.into()))
    }

    fn fully_qualified_type_label(
        ty: &Type,
        ci: &ComponentInterface,
        config: &Config,
    ) -> anyhow::Result<String> {
        match ty {
            Type::Optional { inner_type } => {
                let inner = fully_qualified_type_label(inner_type, ci, config)?;
                if config.nullness_annotations() {
                    Ok(nullable_type_label(&inner))
                } else {
                    Ok(inner)
                }
            }
            Type::Sequence { inner_type } => {
                // Primitive array labels are already unqualified.
                match compounds::primitive_array_code_type(inner_type) {
                    Some(array_type) => Ok(array_type.type_label(ci, config)),
                    None => Ok(format!(
                        "java.util.List<{}>",
                        fully_qualified_type_label(inner_type, ci, config)?
                    )),
                }
            }
            Type::Set { inner_type } => Ok(format!(
                "java.util.Set<{}>",
                hashed_fully_qualified_type_label(inner_type, ci, config)?
            )),
            Type::Map {
                key_type,
                value_type,
            } => Ok(format!(
                "java.util.Map<{}, {}>",
                hashed_fully_qualified_type_label(key_type, ci, config)?,
                fully_qualified_type_label(value_type, ci, config)?
            )),
            // `Box<T>` exists only in scaffolding; the bindings name `T`.
            Type::Box { inner_type } => fully_qualified_type_label(inner_type, ci, config),
            Type::Enum { .. }
            | Type::Record { .. }
            | Type::Object { .. }
            | Type::CallbackInterface { .. }
            | Type::Custom { .. } => {
                let class_name = ty
                    .name()
                    .map(|nm| JavaCodeOracle.class_name(ci, nm))
                    .ok_or_else(|| anyhow::anyhow!("type {:?} has no name", ty))?;
                let package_name = package_for_type(ty, ci, config)?;
                Ok(format!("{}.{}", package_name, class_name))
            }
            _ => Ok(JavaCodeOracle.find(ty).type_label(ci, config)),
        }
    }

    /// As [`fully_qualified_type_label`], for a `Set` element or `Map` key. See
    /// [`compounds::Hashed`].
    fn hashed_fully_qualified_type_label(
        ty: &Type,
        ci: &ComponentInterface,
        config: &Config,
    ) -> anyhow::Result<String> {
        if !compounds::needs_hashed_rendering(ty) {
            return fully_qualified_type_label(ty, ci, config);
        }
        match ty {
            Type::Sequence { inner_type } => Ok(format!(
                "java.util.List<{}>",
                hashed_fully_qualified_type_label(inner_type, ci, config)?
            )),
            Type::Optional { inner_type } => {
                let inner = hashed_fully_qualified_type_label(inner_type, ci, config)?;
                Ok(if config.nullness_annotations() {
                    nullable_type_label(&inner)
                } else {
                    inner
                })
            }
            Type::Bytes => Ok("java.util.List<java.lang.Byte>".to_string()),
            _ => unreachable!("needs_hashed_rendering matches only Sequence, Optional, and Bytes"),
        }
    }

    fn package_for_type(
        ty: &Type,
        ci: &ComponentInterface,
        config: &Config,
    ) -> anyhow::Result<String> {
        if ci.is_external(ty) {
            let module_path = ty
                .module_path()
                .ok_or_else(|| anyhow::anyhow!("external type {:?} missing module path", ty))?;
            let namespace = ci.namespace_for_module_path(module_path)?;
            Ok(config.external_type_package_name(module_path, namespace))
        } else {
            Ok(config.package_name())
        }
    }

    /// Returns the [`ComponentInterface`] that owns `module_path`: `ci` itself for its own crate,
    /// otherwise the one loaded for the external crate.
    fn component_interface_for_module_path<'a>(
        ci: &'a ComponentInterface,
        module_path: &str,
    ) -> Option<&'a ComponentInterface> {
        if uniffi_meta::crate_name(module_path) == ci.crate_name() {
            Some(ci)
        } else {
            ci.find_component_interface(module_path)
        }
    }

    #[askama::filter_fn]
    pub(super) fn canonical_name(
        as_ct: &impl AsCodeType,
        _v: &dyn askama::Values,
    ) -> Result<String, askama::Error> {
        Ok(as_ct.as_codetype().canonical_name())
    }

    /// Check if a type is external (from another crate)
    #[askama::filter_fn]
    pub(super) fn is_external(
        as_type: &impl AsType,
        _v: &dyn askama::Values,
        ci: &ComponentInterface,
    ) -> Result<bool, askama::Error> {
        Ok(ci.is_external(&as_type.as_type()))
    }

    #[askama::filter_fn]
    pub(super) fn ffi_converter_instance(
        as_ct: &impl AsCodeType,
        _v: &dyn askama::Values,
        config: &Config,
        ci: &ComponentInterface,
    ) -> Result<String, askama::Error> {
        Ok(as_ct.as_codetype().ffi_converter_instance(config, ci))
    }

    #[askama::filter_fn]
    pub(super) fn ffi_converter_name(
        as_ct: &impl AsCodeType,
        _v: &dyn askama::Values,
    ) -> Result<String, askama::Error> {
        Ok(as_ct.as_codetype().ffi_converter_name())
    }

    #[askama::filter_fn]
    pub(super) fn lower_fn(
        as_ct: &impl AsCodeType,
        _v: &dyn askama::Values,
        config: &Config,
        ci: &ComponentInterface,
    ) -> Result<String, askama::Error> {
        Ok(format!(
            "{}.lower",
            as_ct.as_codetype().ffi_converter_instance(config, ci)
        ))
    }

    #[askama::filter_fn]
    pub(super) fn allocation_size_fn(
        as_ct: &impl AsCodeType,
        _v: &dyn askama::Values,
        config: &Config,
        ci: &ComponentInterface,
    ) -> Result<String, askama::Error> {
        Ok(format!(
            "{}.allocationSize",
            as_ct.as_codetype().ffi_converter_instance(config, ci)
        ))
    }

    #[askama::filter_fn]
    pub(super) fn write_fn(
        as_ct: &impl AsCodeType,
        _v: &dyn askama::Values,
        config: &Config,
        ci: &ComponentInterface,
    ) -> Result<String, askama::Error> {
        Ok(format!(
            "{}.write",
            as_ct.as_codetype().ffi_converter_instance(config, ci)
        ))
    }

    #[askama::filter_fn]
    pub(super) fn lift_fn(
        as_ct: &impl AsCodeType,
        _v: &dyn askama::Values,
        config: &Config,
        ci: &ComponentInterface,
    ) -> Result<String, askama::Error> {
        Ok(format!(
            "{}.lift",
            as_ct.as_codetype().ffi_converter_instance(config, ci)
        ))
    }

    #[askama::filter_fn]
    pub(super) fn read_fn(
        as_ct: &impl AsCodeType,
        _v: &dyn askama::Values,
        config: &Config,
        ci: &ComponentInterface,
    ) -> Result<String, askama::Error> {
        Ok(format!(
            "{}.read",
            as_ct.as_codetype().ffi_converter_instance(config, ci)
        ))
    }

    // Get the idiomatic Java rendering of an integer.
    fn int_literal(t: &Option<Type>, base10: String) -> Result<String, askama::Error> {
        if let Some(t) = t {
            match t {
                // Byte and Short need explicit casts in Java
                Type::Int8 | Type::UInt8 => Ok(format!("(byte){}", base10)),
                Type::Int16 | Type::UInt16 => Ok(format!("(short){}", base10)),
                Type::Int32 => Ok(base10),
                // Java literals are signed and unsuffixed ones parse as `int`, so longs need the
                // `L` suffix, and the upper half of an unsigned repr only fits as hex, which
                // carries the bit pattern into the signed type.
                Type::UInt32 => match base10.parse::<u32>() {
                    Ok(v) if v > i32::MAX as u32 => Ok(format!("0x{:X}", v)),
                    Ok(_) => Ok(base10),
                    Err(_) => Err(to_askama_error(&format!("invalid u32 literal: {base10}"))),
                },
                Type::Int64 => Ok(format!("{}L", base10)),
                Type::UInt64 => match base10.parse::<u64>() {
                    Ok(v) if v > i64::MAX as u64 => Ok(format!("0x{:X}L", v)),
                    Ok(_) => Ok(format!("{}L", base10)),
                    Err(_) => Err(to_askama_error(&format!("invalid u64 literal: {base10}"))),
                },
                _ => Err(to_askama_error("Only ints are supported.")),
            }
        } else {
            Err(to_askama_error("Enum hasn't defined a repr"))
        }
    }

    // Get the idiomatic Java rendering of an individual enum variant's discriminant
    #[askama::filter_fn]
    pub fn variant_discr_literal(
        e: &Enum,
        _v: &dyn askama::Values,
        index: &usize,
    ) -> Result<String, askama::Error> {
        let literal = e.variant_discr(*index).expect("invalid index");
        match literal {
            // Java doesn't convert between signed and unsigned by default
            // so we'll need to make sure we define the type as appropriately
            Literal::UInt(v, _, _) => int_literal(e.variant_discr_type(), v.to_string()),
            Literal::Int(v, _, _) => int_literal(e.variant_discr_type(), v.to_string()),
            _ => Err(to_askama_error("Only ints are supported.")),
        }
    }

    /// FFI type name (primitive for scalars, MemorySegment for everything else)
    #[askama::filter_fn]
    pub fn ffi_type_name(
        type_: &FfiType,
        _v: &dyn askama::Values,
        config: &Config,
        ci: &ComponentInterface,
    ) -> Result<String, askama::Error> {
        Ok(JavaCodeOracle.ffi_type_label(type_, config, ci))
    }

    /// Returns the primitive call suffix (e.g. "Long", "Int") for primitive-specialized
    /// uniffiRustCall variants. Returns empty string for types where the high-level Java
    /// primitive doesn't match the FFI primitive (e.g. Boolean→byte) or non-primitive types.
    #[askama::filter_fn]
    pub fn primitive_call_suffix(
        as_ct: &impl AsCodeType,
        _v: &dyn askama::Values,
    ) -> Result<String, askama::Error> {
        // Only bypass FfiConverter when the Java primitive matches the FFI primitive.
        // Boolean is excluded because it's `boolean` in Java but `byte` at the FFI level.
        Ok(
            match as_ct.as_codetype().type_label_primitive().as_deref() {
                Some("byte") => "Byte",
                Some("short") => "Short",
                Some("int") => "Int",
                Some("long") => "Long",
                Some("float") => "Float",
                Some("double") => "Double",
                _ => "",
            }
            .to_string(),
        )
    }

    /// Returns true if the argument's FFI type is a primitive where the Java type matches
    /// the FFI type directly (no conversion needed). Used to skip lower_fn for primitive args.
    /// Excludes boolean (Java `boolean` vs FFI `byte`).
    #[askama::filter_fn]
    pub fn has_primitive_ffi_type(
        as_ct: &impl AsCodeType,
        _v: &dyn askama::Values,
    ) -> Result<bool, askama::Error> {
        Ok(matches!(
            as_ct.as_codetype().type_label_primitive().as_deref(),
            Some("byte" | "short" | "int" | "long" | "float" | "double")
        ))
    }

    /// Maps FfiType to ValueLayout constant for FunctionDescriptor
    #[askama::filter_fn]
    pub fn ffi_value_layout(
        type_: &FfiType,
        _v: &dyn askama::Values,
    ) -> Result<String, askama::Error> {
        Ok(JavaCodeOracle.ffi_value_layout(type_))
    }

    /// Generate the full structLayout body for an FfiStruct, with computed padding
    #[askama::filter_fn]
    pub fn ffi_struct_layout_body(
        ffi_struct: &uniffi_bindgen::interface::FfiStruct,
        _v: &dyn askama::Values,
    ) -> Result<String, askama::Error> {
        let mut parts = Vec::new();
        let mut offset: usize = 0;
        for field in ffi_struct.fields() {
            let field_type = field.type_();
            let alignment = JavaCodeOracle.ffi_type_alignment(&field_type);
            // Insert padding if needed for alignment
            let padding = if !offset.is_multiple_of(alignment) {
                alignment - (offset % alignment)
            } else {
                0
            };
            if padding > 0 {
                parts.push(format!(
                    "java.lang.foreign.MemoryLayout.paddingLayout({})",
                    padding
                ));
                offset += padding;
            }
            let layout = JavaCodeOracle.ffi_struct_field_layout(&field_type);
            let field_name = JavaCodeOracle.var_name_raw(field.name());
            parts.push(format!("{}.withName(\"{}\")", layout, field_name));
            // Advance offset
            let size = JavaCodeOracle.ffi_type_size(&field_type);
            if size > 0 {
                offset += size;
            } else {
                // Unknown size (e.g., user-defined FfiStruct) - can't compute further padding
                // but alignment was already handled
                offset = 0; // reset; further padding may be wrong but this is rare
            }
        }
        Ok(parts.join(",\n        "))
    }

    /// Maps FfiType to UNALIGNED ValueLayout for struct field access
    #[askama::filter_fn]
    pub fn ffi_value_layout_unaligned(
        type_: &FfiType,
        _v: &dyn askama::Values,
    ) -> Result<String, askama::Error> {
        Ok(JavaCodeOracle.ffi_value_layout_unaligned(type_))
    }

    /// Cast prefix for invokeExact() return values
    #[askama::filter_fn]
    pub fn ffi_invoke_exact_cast(
        type_: &FfiType,
        _v: &dyn askama::Values,
    ) -> Result<String, askama::Error> {
        Ok(JavaCodeOracle.ffi_invoke_exact_cast(type_))
    }

    /// Returns true if the FFI return type is a struct needing SegmentAllocator
    #[askama::filter_fn]
    pub fn ffi_type_is_struct(
        type_: &FfiType,
        _v: &dyn askama::Values,
    ) -> Result<bool, askama::Error> {
        Ok(JavaCodeOracle.ffi_type_is_struct(type_))
    }

    /// Returns true if this is an embedded struct (slice-based access in struct fields)
    #[askama::filter_fn]
    pub fn ffi_type_is_embedded_struct(
        type_: &FfiType,
        _v: &dyn askama::Values,
    ) -> Result<bool, askama::Error> {
        Ok(JavaCodeOracle.ffi_type_is_embedded_struct(type_))
    }

    /// Get the struct class name for an FFI struct type
    #[askama::filter_fn]
    pub fn ffi_struct_type_name(
        type_: &FfiType,
        _v: &dyn askama::Values,
    ) -> Result<String, askama::Error> {
        Ok(JavaCodeOracle.ffi_struct_type_name(type_))
    }

    /// FFI type name using boxed types for generic contexts (accepts high-level Type)
    #[askama::filter_fn]
    pub fn ffi_type_name_boxed(
        type_: &impl AsType,
        _v: &dyn askama::Values,
    ) -> Result<String, askama::Error> {
        let ffi_type: FfiType = type_.as_type().into();
        Ok(JavaCodeOracle.ffi_type_label_boxed(&ffi_type))
    }

    /// Get the interface name for a trait implementation (for external trait interfaces).
    #[askama::filter_fn]
    pub fn trait_interface_name(
        trait_ty: &Type,
        _v: &dyn askama::Values,
        ci: &ComponentInterface,
    ) -> Result<String, askama::Error> {
        trait_interface_name_for(trait_ty, ci)
    }

    pub(super) fn trait_interface_name_for(
        trait_ty: &Type,
        ci: &ComponentInterface,
    ) -> Result<String, askama::Error> {
        let Some(module_path) = trait_ty.module_path() else {
            return Err(to_askama_error(&format!(
                "Invalid trait_type: {trait_ty:?}"
            )));
        };
        let Some(ci_look) = component_interface_for_module_path(ci, module_path) else {
            return Err(to_askama_error(&format!(
                "no interface with module_path: {}",
                module_path
            )));
        };

        let (obj_name, has_callback_interface) = match trait_ty {
            Type::Object { name, .. } => {
                let Some(obj) = ci_look.get_object_definition(name) else {
                    return Err(to_askama_error(&format!(
                        "trait interface not found: {}",
                        name
                    )));
                };
                (name, obj.has_callback_interface())
            }
            Type::CallbackInterface { name, .. } => (name, true),
            _ => {
                return Err(to_askama_error(&format!(
                    "Invalid trait_type: {trait_ty:?}"
                )));
            }
        };

        let class_name = JavaCodeOracle.class_name(ci_look, obj_name);
        if has_callback_interface {
            Ok(class_name)
        } else {
            Ok(format!("{}Interface", class_name))
        }
    }

    /// Get the idiomatic Java rendering of a class name from a string.
    #[askama::filter_fn]
    pub fn class_name<S: AsRef<str>>(
        nm: S,
        _v: &dyn askama::Values,
        ci: &ComponentInterface,
    ) -> Result<String, askama::Error> {
        Ok(JavaCodeOracle.class_name(ci, nm.as_ref()))
    }

    /// Get the idiomatic Java rendering of a class name from a Type.
    #[askama::filter_fn]
    pub fn class_name_from_type(
        as_type: &impl AsType,
        _v: &dyn askama::Values,
        ci: &ComponentInterface,
    ) -> Result<String, askama::Error> {
        let type_ = as_type.as_type();
        let name = match &type_ {
            Type::Enum { name, .. } => name,
            Type::Object { name, .. } => name,
            Type::Record { name, .. } => name,
            Type::Custom { name, .. } => name,
            Type::CallbackInterface { name, .. } => name,
            _ => {
                return Err(to_askama_error(&format!(
                    "class_name_from_type: unsupported type {:?}",
                    type_
                )));
            }
        };
        Ok(JavaCodeOracle.class_name(ci, name))
    }

    /// Get the idiomatic Java rendering of a function name.
    #[askama::filter_fn]
    pub fn fn_name<S: AsRef<str>>(nm: S, _v: &dyn askama::Values) -> Result<String, askama::Error> {
        Ok(JavaCodeOracle.fn_name(nm.as_ref()))
    }

    /// Get the idiomatic Java rendering of a variable name.
    #[askama::filter_fn]
    pub fn var_name<S: AsRef<str>>(
        nm: S,
        _v: &dyn askama::Values,
    ) -> Result<String, askama::Error> {
        Ok(JavaCodeOracle.var_name(nm.as_ref()))
    }

    /// Get the idiomatic Java rendering of a variable name, without altering reserved words.
    #[askama::filter_fn]
    pub fn var_name_raw<S: AsRef<str>>(
        nm: S,
        _v: &dyn askama::Values,
    ) -> Result<String, askama::Error> {
        Ok(JavaCodeOracle.var_name_raw(nm.as_ref()))
    }

    /// Get the idiomatic Java setter method name.
    #[askama::filter_fn]
    pub fn setter<S: AsRef<str>>(nm: S, _v: &dyn askama::Values) -> Result<String, askama::Error> {
        Ok(JavaCodeOracle.setter(nm.as_ref()))
    }

    /// Get a String representing the name used for an individual enum variant.
    #[askama::filter_fn]
    pub fn variant_name(
        variant: &Variant,
        _v: &dyn askama::Values,
    ) -> Result<String, askama::Error> {
        Ok(JavaCodeOracle.enum_variant_name(variant.name()))
    }

    #[askama::filter_fn]
    pub fn error_variant_name(
        variant: &Variant,
        _v: &dyn askama::Values,
    ) -> Result<String, askama::Error> {
        let name = variant.name().to_string().to_upper_camel_case();
        Ok(JavaCodeOracle.convert_error_suffix(&name))
    }

    /// Get the idiomatic Java rendering of an FFI callback function name
    #[askama::filter_fn]
    pub fn ffi_callback_name<S: AsRef<str>>(
        nm: S,
        _v: &dyn askama::Values,
    ) -> Result<String, askama::Error> {
        Ok(JavaCodeOracle.ffi_callback_name(nm.as_ref()))
    }

    /// Get the idiomatic Java rendering of an FFI struct name
    #[askama::filter_fn]
    pub fn ffi_struct_name<S: AsRef<str>>(
        nm: S,
        _v: &dyn askama::Values,
    ) -> Result<String, askama::Error> {
        Ok(JavaCodeOracle.ffi_struct_name(nm.as_ref()))
    }

    #[askama::filter_fn]
    pub fn object_names(
        obj: &Object,
        _v: &dyn askama::Values,
        ci: &ComponentInterface,
    ) -> Result<(String, String), askama::Error> {
        Ok(JavaCodeOracle.object_names(ci, obj))
    }

    // `#[askama::filter_fn]` turns each filter into a struct, so filters can't call each other.
    fn inner_return_type(
        callable: &impl Callable,
        ci: &ComponentInterface,
        config: &Config,
    ) -> String {
        callable.return_type().map_or_else(
            || "java.lang.Void".to_string(),
            |t| t.as_codetype().type_label(ci, config),
        )
    }

    #[askama::filter_fn]
    pub fn async_inner_return_type(
        callable: impl Callable,
        _v: &dyn askama::Values,
        ci: &ComponentInterface,
        config: &Config,
    ) -> Result<String, askama::Error> {
        Ok(inner_return_type(&callable, ci, config))
    }

    #[askama::filter_fn]
    pub fn async_return_type(
        callable: impl Callable,
        _v: &dyn askama::Values,
        ci: &ComponentInterface,
        config: &Config,
    ) -> Result<String, askama::Error> {
        let inner_type = inner_return_type(&callable, ci, config);
        if callable.is_async() {
            Ok(format!(
                "java.util.concurrent.CompletableFuture<{inner_type}>"
            ))
        } else {
            Ok(inner_type)
        }
    }

    #[askama::filter_fn]
    pub fn async_poll(
        callable: impl Callable,
        _v: &dyn askama::Values,
        ci: &ComponentInterface,
    ) -> Result<String, askama::Error> {
        let ffi_func = callable.ffi_rust_future_poll(ci);
        Ok(format!(
            "(_uniffiFuture, _uniffiCallback, _uniffiContinuationHandle) -> UniffiLib.{ffi_func}(_uniffiFuture, _uniffiCallback, _uniffiContinuationHandle)"
        ))
    }

    #[askama::filter_fn]
    pub fn async_complete(
        callable: impl Callable,
        _v: &dyn askama::Values,
        ci: &ComponentInterface,
        config: &Config,
    ) -> Result<String, askama::Error> {
        let ffi_func = callable.ffi_rust_future_complete(ci);
        // The complete function returns a RustBuffer for types that use RustBuffer FFI,
        // which is a struct and needs a SegmentAllocator.
        let needs_allocator = callable.return_type().is_some_and(|t| {
            let ffi_type: FfiType = t.into();
            JavaCodeOracle.ffi_type_is_struct(&ffi_type)
        });
        let allocator_arg = if needs_allocator {
            "_uniffiAllocator, "
        } else {
            ""
        };
        let call = format!("UniffiLib.{ffi_func}({allocator_arg}_uniffiFuture, _uniffiStatus)");
        Ok(format!(
            "(_uniffiAllocator, _uniffiFuture, _uniffiStatus) -> {call}"
        ))
    }

    #[askama::filter_fn]
    pub fn async_cancel(
        callable: impl Callable,
        _v: &dyn askama::Values,
        ci: &ComponentInterface,
    ) -> Result<String, askama::Error> {
        let ffi_func = callable.ffi_rust_future_cancel(ci);
        Ok(format!(
            "(_uniffiFuture) -> UniffiLib.{ffi_func}(_uniffiFuture)"
        ))
    }

    #[askama::filter_fn]
    pub fn async_free(
        callable: impl Callable,
        _v: &dyn askama::Values,
        ci: &ComponentInterface,
    ) -> Result<String, askama::Error> {
        let ffi_func = callable.ffi_rust_future_free(ci);
        Ok(format!(
            "(_uniffiFuture) -> UniffiLib.{ffi_func}(_uniffiFuture)"
        ))
    }

    /// Remove the "`" chars we put around function/variable names
    ///
    /// These are used to avoid name clashes with java identifiers, but sometimes you want to
    /// render the name unquoted.  One example is the message property for errors where we want to
    /// display the name for the user.
    #[askama::filter_fn]
    pub fn unquote<S: AsRef<str>>(nm: S, _v: &dyn askama::Values) -> Result<String, askama::Error> {
        Ok(nm.as_ref().trim_matches('`').to_string())
    }

    /// Get the idiomatic Java rendering of docstring
    #[askama::filter_fn]
    pub fn docstring<S: AsRef<str>>(
        docstring: S,
        _v: &dyn askama::Values,
        spaces: &i32,
    ) -> Result<String, askama::Error> {
        Ok(javadoc(&textwrap::dedent(docstring.as_ref()), *spaces))
    }

    /// Javadoc for one overload of an async callable.
    #[askama::filter_fn]
    pub fn async_docstring(
        callable: impl Callable,
        _v: &dyn askama::Values,
        spaces: &i32,
        with_executor: bool,
    ) -> Result<String, askama::Error> {
        let mut body = String::new();
        if let Some(docstring) = callable.docstring() {
            body.push_str(&textwrap::dedent(docstring));
            body.push_str("\n\n");
        }
        body.push_str(if with_executor {
            ASYNC_EXECUTOR_PARAM_DOC
        } else {
            ASYNC_COMMON_POOL_DOC
        });
        Ok(javadoc(&body, *spaces))
    }

    const ASYNC_COMMON_POOL_DOC: &str = "\
Re-polls and completes on {@link java.util.concurrent.ForkJoinPool#commonPool()}. See the overload
taking an {@link java.util.concurrent.Executor} for the contract an executor must meet.";

    const ASYNC_EXECUTOR_PARAM_DOC: &str = "\
@param _uniffiExecutor runs every re-poll and the completion of the returned future. The first
    poll runs on the calling thread, before this method returns. Any executor that hands tasks to
    its own threads works: {@link java.util.concurrent.ForkJoinPool#commonPool()}, a fixed, cached
    or single-thread pool, or a virtual-thread executor. Rust invokes the continuation from inside
    {@code Waker::wake()}, so an executor that runs tasks on the submitting thread, such as
    {@code Runnable::run}, polls the future from within its own waker and deadlocks any future
    that holds a lock while waking. Cancelling the returned future signals Rust; the pipeline then
    frees the Rust future, so an executor that accepts a task and never runs it, such as one using
    {@link java.util.concurrent.ThreadPoolExecutor.DiscardPolicy} or one whose queue was drained
    by {@code shutdownNow()}, leaks the Rust future and everything it owns.";

    fn javadoc(body: &str, spaces: i32) -> String {
        // `*/` ends the comment, and javac decodes `\u` escapes inside comments too.
        let escaped = body.replace("*/", "*&#47;").replace("\\u", "&#92;u");
        let middle = textwrap::indent(&escaped, " * ");
        let wrapped = format!("/**\n{middle}\n */");
        let spaces = usize::try_from(spaces).unwrap_or_default();
        textwrap::indent(&wrapped, &" ".repeat(spaces))
    }

    /// Returns the type name suitable for use in field declarations, method parameters, and return types.
    /// For non-optional primitives, returns the primitive type (int, long, boolean, etc.).
    /// For optional types and all other types, returns the boxed/object type.
    #[askama::filter_fn]
    pub fn type_name_for_field(
        as_ct: &impl AsCodeType,
        _v: &dyn askama::Values,
        ci: &ComponentInterface,
        config: &Config,
    ) -> Result<String, askama::Error> {
        Ok(field_type_label(as_ct, ci, config))
    }

    fn field_type_label(
        as_ct: &impl AsCodeType,
        ci: &ComponentInterface,
        config: &Config,
    ) -> String {
        let codetype = as_ct.as_codetype();
        codetype
            .type_label_primitive()
            .unwrap_or_else(|| codetype.type_label(ci, config))
    }

    /// Java type for an argument being passed *to* Rust. A zero-copy `&[u8]` or `&mut [u8]` takes
    /// a direct `java.nio.ByteBuffer`, the only Java type with a stable native address.
    #[askama::filter_fn]
    pub fn lower_type_name_for_arg(
        arg: &Argument,
        _v: &dyn askama::Values,
        ci: &ComponentInterface,
        config: &Config,
    ) -> Result<String, askama::Error> {
        if arg.is_borrowed_bytes() {
            Ok("java.nio.ByteBuffer".to_string())
        } else {
            Ok(field_type_label(&arg, ci, config))
        }
    }

    #[askama::filter_fn]
    pub fn has_borrowed_bytes_args(
        callable: impl Callable,
        _v: &dyn askama::Values,
    ) -> Result<bool, askama::Error> {
        Ok(callable.arguments().iter().any(|a| a.is_borrowed_bytes()))
    }

    /// Rust reads the buffer during the call while nothing in the generated Java touches it again,
    /// so without a fence the JIT is free to treat it as dead and let the buffer be collected -
    /// freeing the memory Rust is reading. The lambda that lowers the argument happens to keep it
    /// reachable today; the fence stops that being load-bearing.
    #[askama::filter_fn]
    pub fn reachability_fences(
        callable: impl Callable,
        _v: &dyn askama::Values,
    ) -> Result<String, askama::Error> {
        Ok(callable
            .arguments()
            .iter()
            .filter(|a| a.is_borrowed_bytes())
            .map(|a| {
                format!(
                    "java.lang.ref.Reference.reachabilityFence({});",
                    JavaCodeOracle.var_name(a.name())
                )
            })
            .collect::<Vec<_>>()
            .join("\n            "))
    }

    #[askama::filter_fn]
    pub fn lower_fn_for_arg(
        arg: &Argument,
        _v: &dyn askama::Values,
        config: &Config,
        ci: &ComponentInterface,
    ) -> Result<String, askama::Error> {
        if arg.is_borrowed_bytes_mut() {
            Ok("FfiConverterByRefBytes.INSTANCE.lowerMut".to_string())
        } else if arg.is_borrowed_bytes() {
            Ok("FfiConverterByRefBytes.INSTANCE.lower".to_string())
        } else {
            Ok(format!(
                "{}.lower",
                arg.as_codetype().ffi_converter_instance(config, ci)
            ))
        }
    }

    /// Always returns the boxed type name, for use in generic contexts like CompletableFuture<T>.
    /// This is the same as type_name but with a clearer name for template readability.
    #[askama::filter_fn]
    pub fn boxed_type_name(
        as_ct: &impl AsCodeType,
        _v: &dyn askama::Values,
        ci: &ComponentInterface,
        config: &Config,
    ) -> Result<String, askama::Error> {
        Ok(as_ct.as_codetype().type_label(ci, config))
    }

    /// Generates an equality expression for comparing two values of a field's type.
    /// For primitives: returns "left == right"
    /// For floats: "Type.compare(left, right) == 0", which agrees with `Type.hashCode` on NaN
    /// and signed zero where `==` does not
    /// For other primitives: "left == right"
    /// For array-holding types (see [`compounds::contains_array_rendering`]): "UniffiDeepValue.equals(left, right)"
    /// For objects: returns "java.util.Objects.equals(left, right)"
    #[askama::filter_fn]
    pub fn equals_expr<T: AsCodeType + AsType, L: std::fmt::Display, R: std::fmt::Display>(
        field: &T,
        _v: &dyn askama::Values,
        left: L,
        right: R,
    ) -> Result<String, askama::Error> {
        match field.as_type() {
            Type::Float32 => Ok(format!("java.lang.Float.compare({}, {}) == 0", left, right)),
            Type::Float64 => Ok(format!(
                "java.lang.Double.compare({}, {}) == 0",
                left, right
            )),
            _ if field.as_codetype().type_label_primitive().is_some() => {
                Ok(format!("{} == {}", left, right))
            }
            ty if compounds::contains_array_rendering(&ty) => {
                Ok(format!("UniffiDeepValue.equals({}, {})", left, right))
            }
            _ => Ok(format!("java.util.Objects.equals({}, {})", left, right)),
        }
    }

    /// A field's contribution to a hash accumulation. Primitives dispatch to their boxed type's
    /// static hashCode so nothing boxes; array-holding types (see
    /// [`compounds::contains_array_rendering`]) go through `UniffiDeepValue`.
    #[askama::filter_fn]
    pub fn hash_code_expr<T: AsType, V: std::fmt::Display>(
        field: &T,
        _v: &dyn askama::Values,
        value: V,
    ) -> Result<String, askama::Error> {
        match field.as_type() {
            Type::Boolean => Ok(format!("java.lang.Boolean.hashCode({})", value)),
            Type::Int8 | Type::UInt8 => Ok(format!("java.lang.Byte.hashCode({})", value)),
            Type::Int16 | Type::UInt16 => Ok(format!("java.lang.Short.hashCode({})", value)),
            Type::Int32 | Type::UInt32 => Ok(format!("java.lang.Integer.hashCode({})", value)),
            Type::Int64 | Type::UInt64 => Ok(format!("java.lang.Long.hashCode({})", value)),
            Type::Float32 => Ok(format!("java.lang.Float.hashCode({})", value)),
            Type::Float64 => Ok(format!("java.lang.Double.hashCode({})", value)),
            ty if compounds::contains_array_rendering(&ty) => {
                Ok(format!("UniffiDeepValue.hashCode({})", value))
            }
            _ => Ok(format!("java.util.Objects.hashCode({})", value)),
        }
    }

    /// As [`hash_code_expr`], for positions whose components are reference types.
    #[askama::filter_fn]
    pub fn boxed_hash_code_expr<T: AsType, V: std::fmt::Display>(
        field: &T,
        _v: &dyn askama::Values,
        value: V,
    ) -> Result<String, askama::Error> {
        if compounds::contains_array_rendering(&field.as_type()) {
            Ok(format!("UniffiDeepValue.hashCode({})", value))
        } else {
            Ok(format!("java.util.Objects.hashCode({})", value))
        }
    }

    /// As [`equals_expr`], for positions whose components are reference types (enum variant
    /// records box their primitives, so `==` would compare boxed identities).
    #[askama::filter_fn]
    pub fn boxed_equals_expr<T: AsType, L: std::fmt::Display, R: std::fmt::Display>(
        field: &T,
        _v: &dyn askama::Values,
        left: L,
        right: R,
    ) -> Result<String, askama::Error> {
        if compounds::contains_array_rendering(&field.as_type()) {
            Ok(format!("UniffiDeepValue.equals({}, {})", left, right))
        } else {
            Ok(format!("java.util.Objects.equals({}, {})", left, right))
        }
    }

    /// See [`compounds::contains_array_rendering`].
    #[askama::filter_fn]
    pub fn contains_array_rendering(
        as_type: &impl AsType,
        _v: &dyn askama::Values,
    ) -> Result<bool, askama::Error> {
        Ok(compounds::contains_array_rendering(&as_type.as_type()))
    }

    /// Whether any field's rendering needs `UniffiDeepValue` equality. See
    /// [`compounds::contains_array_rendering`].
    #[askama::filter_fn]
    pub fn has_array_rendered_field(
        fields: &[Field],
        _v: &dyn askama::Values,
    ) -> Result<bool, askama::Error> {
        Ok(fields
            .iter()
            .any(|f| compounds::contains_array_rendering(&f.as_type())))
    }

    /// The Java name of a field: `v{index}` for a tuple variant's positional fields. Mirrors the
    /// `field_name` template macro for use in expression positions.
    #[askama::filter_fn]
    pub fn field_java_name(
        field: &Field,
        _v: &dyn askama::Values,
        index: &usize,
    ) -> Result<String, askama::Error> {
        if field.name().is_empty() {
            Ok(format!("v{index}"))
        } else {
            Ok(JavaCodeOracle.var_name(field.name()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use uniffi_bindgen::interface::ComponentInterface;
    use uniffi_meta::{
        CallbackInterfaceMetadata, CustomTypeMetadata, EnumMetadata, EnumShape, FieldMetadata,
        FnMetadata, FnParamMetadata, LiteralMetadata, Metadata, MetadataGroup, MethodMetadata,
        NamespaceMetadata, ObjectImpl, ObjectMetadata, ObjectTraitImplMetadata, PassBy, Radix,
        RecordMetadata, TraitKind, TraitMethodMetadata, Type, VariantMetadata,
    };

    #[test]
    fn var_name_never_yields_underscore_prefixed_non_keyword() {
        for input in [
            "_status",
            "__uniffi_handle",
            "_",
            "uniffi_handle",
            "_uniffiHandle",
            "make_call",
            "_allocator",
            "it",
        ] {
            let name = JavaCodeOracle.var_name(input);
            let rest = name.strip_prefix('_');
            assert!(
                rest.is_none_or(|rest| KEYWORDS.contains(rest)),
                "{input:?} rendered as {name:?}, which a template-owned `_` local could equal"
            );
        }
        assert_eq!(JavaCodeOracle.var_name("int"), "_int");
        assert_eq!(JavaCodeOracle.var_name("uniffi_handle"), "uniffiHandle");
    }

    #[test]
    fn error_variant_holding_an_object_is_closeable() {
        let mut group = test_group();
        group.add_item(Metadata::Object(ObjectMetadata {
            module_path: "test".to_string(),
            name: "Thing".to_string(),
            orig_name: None,
            remote: false,
            imp: ObjectImpl::Struct,
            docstring: None,
        }));
        group.add_item(Metadata::Enum(EnumMetadata {
            orig_name: None,
            module_path: "test".to_string(),
            name: "BoomError".to_string(),
            shape: EnumShape::Error { flat: false },
            remote: false,
            variants: vec![VariantMetadata {
                orig_name: None,
                name: "Boom".to_string(),
                discr: None,
                fields: vec![field(
                    "thing",
                    Type::Object {
                        module_path: "test".to_string(),
                        name: "Thing".to_string(),
                        imp: ObjectImpl::Struct,
                    },
                )],
                docstring: None,
            }],
            discr_type: None,
            non_exhaustive: false,
            docstring: None,
        }));
        group.add_item(Metadata::Func(FnMetadata {
            orig_name: None,
            module_path: "test".to_string(),
            name: "boom".to_string(),
            is_async: false,
            inputs: vec![],
            return_type: None,
            throws: Some(Type::Enum {
                module_path: "test".to_string(),
                name: "BoomError".to_string(),
            }),
            checksum: None,
            docstring: None,
        }));
        let mut ci = ComponentInterface::from_metadata(group).unwrap();
        ci.derive_ffi_funcs().unwrap();
        let bindings = generate_bindings(&Config::default(), &ci).unwrap();
        assert!(
            bindings.contains(
                "public class BoomException extends java.lang.Exception implements AutoCloseable"
            ),
            "callers catch the base type, so try-with-resources must work there:\n{}",
            error_variant_lines(&bindings)
        );
        assert!(
            bindings.contains("public static class Boom extends BoomException {"),
            "a class cannot `extends A, B`; the base provides AutoCloseable:\n{}",
            error_variant_lines(&bindings)
        );
        assert!(
            bindings.contains("public void close()"),
            "close() cannot narrow AutoCloseable's access:\n{}",
            error_variant_lines(&bindings)
        );
    }

    fn error_variant_lines(bindings: &str) -> String {
        bindings
            .lines()
            .filter(|l| l.contains("class Boom") || l.contains("close()"))
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn preserves_error_type_named_error() {
        // create a metadata group with an error enum named only "Error" and a
        // function that always returns that error.
        let mut group = MetadataGroup {
            namespace: NamespaceMetadata {
                crate_name: "test".to_string(),
                name: "test".to_string(),
            },
            namespace_docstring: None,
            items: Default::default(),
        };
        group.add_item(Metadata::Enum(EnumMetadata {
            orig_name: None,
            module_path: "test".to_string(),
            name: "Error".to_string(),
            shape: EnumShape::Error { flat: true },
            remote: false,
            variants: vec![VariantMetadata {
                orig_name: None,
                name: "Oops".to_string(),
                discr: None,
                fields: vec![],
                docstring: None,
            }],
            discr_type: None,
            non_exhaustive: false,
            docstring: None,
        }));
        group.add_item(Metadata::Func(FnMetadata {
            orig_name: None,
            module_path: "test".to_string(),
            name: "always_fails".to_string(),
            is_async: false,
            inputs: vec![],
            return_type: None,
            throws: Some(Type::Enum {
                module_path: "test".to_string(),
                name: "Error".to_string(),
            }),
            checksum: None,
            docstring: None,
        }));
        let ci = ComponentInterface::from_metadata(group).unwrap();
        let bindings = generate_bindings(&Config::default(), &ci).unwrap();

        // show that the generated bindings preserve the name
        // Note: we use java.lang.Exception to avoid collisions with user types
        let relevant_lines = bindings
            .lines()
            .filter(|line| {
                line.contains("class Error extends java.lang.Exception")
                    || line.contains("class Exception extends java.lang.Exception")
                    || line.contains("throws Error")
                    || line.contains("throws Exception")
            })
            .collect::<Vec<_>>()
            .join("\n");

        assert!(
            bindings.contains("public class Error extends java.lang.Exception"),
            "expected generated bindings to preserve the `Error` type name:\n{relevant_lines}"
        );
        assert!(
            bindings.contains("public static void alwaysFails() throws Error"),
            "expected generated bindings to preserve `throws Error`:\n{relevant_lines}"
        );
    }

    #[test]
    fn converts_error_suffix_but_not_bare_error() {
        assert_eq!(
            JavaCodeOracle.convert_error_suffix("ExampleError"),
            "ExampleException"
        );
        assert_eq!(JavaCodeOracle.convert_error_suffix("Error"), "Error");
    }

    fn create_primitive_array_test_group() -> MetadataGroup {
        let mut group = MetadataGroup {
            namespace: NamespaceMetadata {
                crate_name: "test".to_string(),
                name: "test".to_string(),
            },
            namespace_docstring: None,
            items: Default::default(),
        };

        // Add functions for each primitive array type
        let primitive_types = [
            ("process_floats", Type::Float32),
            ("process_doubles", Type::Float64),
            ("process_shorts", Type::Int16),
            ("process_ints", Type::Int32),
            ("process_longs", Type::Int64),
            ("process_bools", Type::Boolean),
        ];

        for (name, inner_type) in primitive_types {
            group.add_item(Metadata::Func(FnMetadata {
                orig_name: None,
                module_path: "test".to_string(),
                name: name.to_string(),
                is_async: false,
                inputs: vec![FnParamMetadata {
                    name: "data".to_string(),
                    ty: Type::Sequence {
                        inner_type: Box::new(inner_type.clone()),
                    },
                    pass_by: PassBy::Value,
                    optional: false,
                    default: None,
                }],
                return_type: Some(Type::Sequence {
                    inner_type: Box::new(inner_type),
                }),
                throws: None,
                checksum: None,
                docstring: None,
            }));
        }

        group
    }

    #[test]
    fn generates_float32_primitive_array() {
        let group = create_primitive_array_test_group();
        let ci = ComponentInterface::from_metadata(group).unwrap();
        let bindings = generate_bindings(&Config::default(), &ci).unwrap();

        assert!(
            bindings.contains("float[]"),
            "expected float[] in generated bindings"
        );
        assert!(
            bindings.contains("FfiConverterFloat32Array"),
            "expected FfiConverterFloat32Array in generated bindings"
        );
        assert!(
            bindings.contains("public static float[] processFloats(float[] data)"),
            "expected processFloats method with float[] signature"
        );
    }

    #[test]
    fn generates_float64_primitive_array() {
        let group = create_primitive_array_test_group();
        let ci = ComponentInterface::from_metadata(group).unwrap();
        let bindings = generate_bindings(&Config::default(), &ci).unwrap();

        assert!(
            bindings.contains("double[]"),
            "expected double[] in generated bindings"
        );
        assert!(
            bindings.contains("FfiConverterFloat64Array"),
            "expected FfiConverterFloat64Array in generated bindings"
        );
        assert!(
            bindings.contains("public static double[] processDoubles(double[] data)"),
            "expected processDoubles method with double[] signature"
        );
    }

    #[test]
    fn box_renders_as_its_inner_type() {
        // `Box<T>` exists only in scaffolding, so leaking it into a signature would name a Java
        // type that was never generated.
        let mut group = MetadataGroup {
            namespace: NamespaceMetadata {
                crate_name: "test".to_string(),
                name: "test".to_string(),
            },
            namespace_docstring: None,
            items: Default::default(),
        };
        group.add_item(Metadata::Func(FnMetadata {
            orig_name: None,
            module_path: "test".to_string(),
            name: "unwrap_box".to_string(),
            is_async: false,
            inputs: vec![FnParamMetadata {
                name: "data".to_string(),
                ty: Type::Box {
                    inner_type: Box::new(Type::String),
                },
                pass_by: PassBy::Value,
                optional: false,
                default: None,
            }],
            return_type: Some(Type::String),
            throws: None,
            checksum: None,
            docstring: None,
        }));

        let mut ci = ComponentInterface::from_metadata(group).unwrap();
        ci.derive_ffi_funcs().unwrap();
        let bindings = generate_bindings(&Config::default(), &ci).unwrap();

        assert!(
            bindings.contains("public static java.lang.String unwrapBox(java.lang.String data)"),
            "expected Box<String> to render as java.lang.String:\n{}",
            bindings
                .lines()
                .filter(|line| line.contains("unwrapBox"))
                .collect::<Vec<_>>()
                .join("\n")
        );
    }

    fn point_type() -> Type {
        Type::Record {
            module_path: "test".to_string(),
            name: "Point".to_string(),
        }
    }

    fn field(name: &str, ty: Type) -> FieldMetadata {
        FieldMetadata {
            orig_name: None,
            name: name.to_string(),
            ty,
            default: None,
            docstring: None,
        }
    }

    /// Renders `enum Shape { Point, Group { ..fields } }` alongside a `Point` record, and returns
    /// the `Group` variant's declaration on one line.
    ///
    /// The variant named `Point` shadows the top-level `Point` from inside the sealed interface,
    /// so any field type that is not package-qualified resolves to the wrong `Point` and fails to
    /// compile.
    fn group_variant_decl(fields: Vec<FieldMetadata>) -> String {
        let mut group = test_group();
        group.add_item(Metadata::Record(RecordMetadata {
            orig_name: None,
            module_path: "test".to_string(),
            name: "Point".to_string(),
            remote: false,
            fields: vec![field("x", Type::Int32)],
            docstring: None,
        }));
        group.add_item(Metadata::Enum(EnumMetadata {
            orig_name: None,
            module_path: "test".to_string(),
            name: "Shape".to_string(),
            shape: EnumShape::Enum,
            remote: false,
            variants: vec![
                VariantMetadata {
                    orig_name: None,
                    name: "Point".to_string(),
                    discr: None,
                    fields: vec![],
                    docstring: None,
                },
                VariantMetadata {
                    orig_name: None,
                    name: "Group".to_string(),
                    discr: None,
                    fields,
                    docstring: None,
                },
            ],
            discr_type: None,
            non_exhaustive: false,
            docstring: None,
        }));
        group.add_item(Metadata::Func(FnMetadata {
            orig_name: None,
            module_path: "test".to_string(),
            name: "get_shape".to_string(),
            is_async: false,
            inputs: vec![],
            return_type: Some(Type::Enum {
                module_path: "test".to_string(),
                name: "Shape".to_string(),
            }),
            throws: None,
            checksum: None,
            docstring: None,
        }));

        let mut ci = ComponentInterface::from_metadata(group).unwrap();
        ci.derive_ffi_funcs().unwrap();
        let bindings = generate_bindings(&Config::default(), &ci).unwrap();

        // The record header and its fields land on separate lines, so match the whole decl.
        let lines: Vec<&str> = bindings.lines().collect();
        let start = lines
            .iter()
            .position(|line| line.contains("record Group("))
            .unwrap_or_else(|| panic!("no Group variant in:\n{bindings}"));
        lines[start..]
            .iter()
            .take_while(|line| !line.contains("implements"))
            .chain(lines[start..].iter().find(|l| l.contains("implements")))
            .copied()
            .collect::<Vec<_>>()
            .join(" ")
    }

    #[test]
    fn set_field_on_an_enum_variant_is_package_qualified() {
        let decl = group_variant_decl(vec![
            field(
                "members",
                Type::Set {
                    inner_type: Box::new(point_type()),
                },
            ),
            field(
                "ordered",
                Type::Sequence {
                    inner_type: Box::new(point_type()),
                },
            ),
        ]);

        assert!(
            decl.contains("java.util.List<uniffi.Point>"),
            "Vec<Point> should be qualified, got: {decl}"
        );
        assert!(
            decl.contains("java.util.Set<uniffi.Point>"),
            "HashSet<Point> should be qualified too, got: {decl}"
        );
    }

    #[test]
    fn box_field_on_an_enum_variant_is_package_qualified() {
        let decl = group_variant_decl(vec![field(
            "boxed",
            Type::Box {
                inner_type: Box::new(point_type()),
            },
        )]);

        assert!(
            decl.contains("uniffi.Point boxed"),
            "Box<Point> should be qualified, got: {decl}"
        );
    }

    #[test]
    fn hashed_field_on_an_enum_variant_keeps_the_boxed_list() {
        let decl = group_variant_decl(vec![
            field(
                "members",
                Type::Set {
                    inner_type: Box::new(Type::Sequence {
                        inner_type: Box::new(Type::Int32),
                    }),
                },
            ),
            field(
                "keyed",
                Type::Map {
                    key_type: Box::new(Type::Sequence {
                        inner_type: Box::new(Type::Int32),
                    }),
                    value_type: Box::new(Type::Sequence {
                        inner_type: Box::new(Type::Int32),
                    }),
                },
            ),
        ]);

        assert!(
            decl.contains("java.util.Set<java.util.List<java.lang.Integer>>"),
            "Set element should stay boxed, got: {decl}"
        );
        assert!(
            decl.contains("java.util.Map<java.util.List<java.lang.Integer>, int[]>"),
            "only the Map key is hashed, got: {decl}"
        );
    }

    #[test]
    fn hashed_primitive_array_stays_boxed_in_a_signature() {
        let mut group = test_group();
        group.add_item(Metadata::Func(FnMetadata {
            orig_name: None,
            module_path: "test".to_string(),
            name: "hashed".to_string(),
            is_async: false,
            inputs: vec![
                FnParamMetadata {
                    name: "set".to_string(),
                    ty: Type::Set {
                        inner_type: Box::new(Type::Sequence {
                            inner_type: Box::new(Type::Int32),
                        }),
                    },
                    pass_by: PassBy::Value,
                    optional: false,
                    default: None,
                },
                FnParamMetadata {
                    name: "map".to_string(),
                    ty: Type::Map {
                        key_type: Box::new(Type::Sequence {
                            inner_type: Box::new(Type::Int32),
                        }),
                        value_type: Box::new(Type::Sequence {
                            inner_type: Box::new(Type::Float64),
                        }),
                    },
                    pass_by: PassBy::Value,
                    optional: false,
                    default: None,
                },
            ],
            return_type: None,
            throws: None,
            checksum: None,
            docstring: None,
        }));
        let mut ci = ComponentInterface::from_metadata(group).unwrap();
        ci.derive_ffi_funcs().unwrap();
        let bindings = generate_bindings(&Config::default(), &ci).unwrap();

        assert!(
            bindings.contains(
                "hashed(java.util.Set<java.util.List<java.lang.Integer>> set, \
                 java.util.Map<java.util.List<java.lang.Integer>, double[]> map)"
            ),
            "hashed positions should stay boxed, values should not:\n{}",
            bindings
                .lines()
                .filter(|l| l.contains("hashed("))
                .collect::<Vec<_>>()
                .join("\n")
        );
        // The boxed rendering needs a converter the array helper does not provide.
        assert!(
            bindings.contains("enum FfiConverterSequenceInteger"),
            "expected the generic sequence converter alongside FfiConverterInt32Array"
        );
        assert!(
            bindings.contains("enum FfiConverterInt32Array"),
            "expected the array helper to still be emitted"
        );
    }

    fn seq(inner: Type) -> Type {
        Type::Sequence {
            inner_type: Box::new(inner),
        }
    }

    fn param(name: &str, ty: Type) -> FnParamMetadata {
        FnParamMetadata {
            name: name.to_string(),
            ty,
            pass_by: PassBy::Value,
            optional: false,
            default: None,
        }
    }

    /// Bindings for an interface holding a single function of these parameters.
    fn bindings_for_fn(inputs: Vec<FnParamMetadata>, config: &Config) -> String {
        let mut group = test_group();
        group.add_item(Metadata::Func(FnMetadata {
            orig_name: None,
            module_path: "test".to_string(),
            name: "subject".to_string(),
            is_async: false,
            inputs,
            return_type: None,
            throws: None,
            checksum: None,
            docstring: None,
        }));
        let mut ci = ComponentInterface::from_metadata(group).unwrap();
        ci.derive_ffi_funcs().unwrap();
        generate_bindings(config, &ci).unwrap()
    }

    #[test]
    fn nested_hashed_sequences_stay_boxed_at_every_depth() {
        let bindings = bindings_for_fn(
            vec![param(
                "nested",
                Type::Set {
                    inner_type: Box::new(seq(seq(Type::Int32))),
                },
            )],
            &Config::default(),
        );

        assert!(
            bindings.contains(
                "java.util.Set<java.util.List<java.util.List<java.lang.Integer>>> nested"
            ),
            "the inner array must stay boxed too, or contains() breaks one level down:\n{}",
            signature_lines(&bindings)
        );
        assert!(
            bindings.contains("enum FfiConverterSequenceSequenceInteger"),
            "expected the hashed converter for the outer sequence"
        );
        assert!(
            bindings.contains("enum FfiConverterSequenceInteger"),
            "expected the hashed converter for the inner sequence"
        );
    }

    #[test]
    fn optional_wrapped_hashed_element_stays_boxed() {
        let bindings = bindings_for_fn(
            vec![param(
                "opt",
                Type::Set {
                    inner_type: Box::new(Type::Optional {
                        inner_type: Box::new(seq(Type::Int32)),
                    }),
                },
            )],
            &Config::default(),
        );

        assert!(
            bindings.contains("java.util.Set<java.util.List<java.lang.Integer>> opt"),
            "an optional element is invisibly nullable but must stay boxed:\n{}",
            signature_lines(&bindings)
        );
        assert!(
            bindings.contains("enum FfiConverterOptionalSequenceInteger"),
            "expected the hashed optional converter"
        );
        assert!(
            bindings.contains("enum FfiConverterSequenceInteger"),
            "expected the hashed converter for the wrapped sequence"
        );
    }

    #[test]
    fn bytes_map_key_stays_boxed() {
        let bindings = bindings_for_fn(
            vec![param(
                "keyed",
                Type::Map {
                    key_type: Box::new(Type::Bytes),
                    value_type: Box::new(Type::String),
                },
            )],
            &Config::default(),
        );

        assert!(
            bindings
                .contains("java.util.Map<java.util.List<java.lang.Byte>, java.lang.String> keyed"),
            "byte[] keys never match on lookup:\n{}",
            signature_lines(&bindings)
        );
        assert!(
            bindings.contains("enum FfiConverterSequenceByte"),
            "expected the byte sequence converter for the hashed key"
        );
    }

    #[test]
    fn hashed_bytes_reuses_an_existing_byte_sequence_converter() {
        let bindings = bindings_for_fn(
            vec![
                param(
                    "hashed",
                    Type::Set {
                        inner_type: Box::new(Type::Bytes),
                    },
                ),
                param("plain", seq(Type::Int8)),
            ],
            &Config::default(),
        );

        assert_eq!(
            bindings.matches("enum FfiConverterSequenceByte ").count(),
            1,
            "hashed bytes and Vec<i8> share a converter; two copies would not compile"
        );
    }

    fn signature_lines(bindings: &str) -> String {
        bindings
            .lines()
            .filter(|l| l.contains("subject("))
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn holder_group() -> MetadataGroup {
        let mut group = test_group();
        group.add_item(Metadata::Record(RecordMetadata {
            orig_name: None,
            module_path: "test".to_string(),
            name: "Holder".to_string(),
            remote: false,
            fields: vec![
                field("label", Type::String),
                field("ratio", Type::Float64),
                field("data", seq(Type::Int32)),
                field("nested", seq(seq(Type::Int32))),
            ],
            docstring: None,
        }));
        group
    }

    #[test]
    fn record_with_array_fields_gets_value_equality() {
        let mut ci = ComponentInterface::from_metadata(holder_group()).unwrap();
        ci.derive_ffi_funcs().unwrap();
        let bindings = generate_bindings(&Config::default(), &ci).unwrap();

        assert!(
            bindings.contains("UniffiDeepValue.equals(data, _uniffiThat.data)"),
            "array fields must compare by value:\n{bindings}"
        );
        assert!(
            bindings.contains("java.lang.Double.compare(ratio, _uniffiThat.ratio) == 0"),
            "`==` on a double breaks reflexivity for NaN:\n{bindings}"
        );
        assert!(
            bindings.contains("31 * _uniffiHash + UniffiDeepValue.hashCode(data)"),
            "array fields must hash by value:\n{bindings}"
        );
        assert!(
            bindings.contains("31 * _uniffiHash + java.lang.Double.hashCode(ratio)"),
            "double fields must hash without boxing:\n{bindings}"
        );
    }

    #[test]
    fn immutable_record_with_array_fields_overrides_equality() {
        let mut ci = ComponentInterface::from_metadata(holder_group()).unwrap();
        ci.derive_ffi_funcs().unwrap();
        let config = Config {
            generate_immutable_records: Some(true),
            ..Config::default()
        };
        let bindings = generate_bindings(&config, &ci).unwrap();

        assert!(
            bindings.contains("public record Holder("),
            "expected an immutable record:\n{bindings}"
        );
        assert!(
            bindings.contains("UniffiDeepValue.equals(data, _uniffiThat.data)"),
            "the record-generated equals sees array components by identity:\n{bindings}"
        );
        assert!(
            bindings.contains("java.lang.Double.compare(ratio, _uniffiThat.ratio) == 0"),
            "the override must keep the record default's NaN reflexivity:\n{bindings}"
        );
    }

    #[test]
    fn custom_type_wrapper_over_arrays_gets_value_equality() {
        let mut group = test_group();
        group.add_item(Metadata::CustomType(CustomTypeMetadata {
            module_path: "test".to_string(),
            name: "IntsKey".to_string(),
            orig_name: None,
            builtin: seq(Type::Int32),
            docstring: None,
        }));
        let mut ci = ComponentInterface::from_metadata(group).unwrap();
        ci.derive_ffi_funcs().unwrap();
        let bindings = generate_bindings(&Config::default(), &ci).unwrap();

        assert!(
            bindings.contains("UniffiDeepValue.equals(value, t.value)"),
            "the wrapper record's array component must compare by value:\n{bindings}"
        );
        assert!(
            bindings.contains("UniffiDeepValue.hashCode(value)"),
            "the wrapper record's hashCode must match its equals:\n{bindings}"
        );
    }

    #[test]
    fn enum_variant_with_array_field_overrides_equality() {
        let mut group = test_group();
        group.add_item(Metadata::Enum(EnumMetadata {
            orig_name: None,
            module_path: "test".to_string(),
            name: "Payload".to_string(),
            shape: EnumShape::Enum,
            remote: false,
            variants: vec![VariantMetadata {
                orig_name: None,
                name: "Ints".to_string(),
                discr: None,
                // A tuple variant, so the positional v1 name has to thread through.
                fields: vec![field("", seq(Type::Int32))],
                docstring: None,
            }],
            discr_type: None,
            non_exhaustive: false,
            docstring: None,
        }));
        let mut ci = ComponentInterface::from_metadata(group).unwrap();
        ci.derive_ffi_funcs().unwrap();
        let bindings = generate_bindings(&Config::default(), &ci).unwrap();

        assert!(
            bindings.contains("UniffiDeepValue.equals(v1, _uniffiThat.v1)"),
            "the variant record's equals sees array components by identity:\n{bindings}"
        );
        assert!(
            bindings.contains("31 * _uniffiHash + UniffiDeepValue.hashCode(v1)"),
            "the variant record's hashCode must match its equals:\n{bindings}"
        );
    }

    #[test]
    fn u64_discriminant_above_signed_max_uses_the_hex_form() {
        let mut group = test_group();
        group.add_item(Metadata::Enum(EnumMetadata {
            orig_name: None,
            module_path: "test".to_string(),
            name: "Big".to_string(),
            shape: EnumShape::Enum,
            remote: false,
            variants: vec![VariantMetadata {
                orig_name: None,
                name: "Hi".to_string(),
                discr: Some(LiteralMetadata::UInt(
                    u64::MAX,
                    Radix::Decimal,
                    Type::UInt64,
                )),
                fields: vec![],
                docstring: None,
            }],
            discr_type: Some(Type::UInt64),
            non_exhaustive: false,
            docstring: None,
        }));
        let mut ci = ComponentInterface::from_metadata(group).unwrap();
        ci.derive_ffi_funcs().unwrap();
        let bindings = generate_bindings(&Config::default(), &ci).unwrap();

        assert!(
            bindings.contains("HI(0xFFFFFFFFFFFFFFFFL)"),
            "a decimal literal for u64::MAX does not compile:\n{}",
            bindings
                .lines()
                .filter(|l| l.contains("HI("))
                .collect::<Vec<_>>()
                .join("\n")
        );
    }

    #[test]
    fn generates_int32_primitive_array() {
        let group = create_primitive_array_test_group();
        let ci = ComponentInterface::from_metadata(group).unwrap();
        let bindings = generate_bindings(&Config::default(), &ci).unwrap();

        assert!(
            bindings.contains("int[]"),
            "expected int[] in generated bindings"
        );
        assert!(
            bindings.contains("FfiConverterInt32Array"),
            "expected FfiConverterInt32Array in generated bindings"
        );
        assert!(
            bindings.contains("public static int[] processInts(int[] data)"),
            "expected processInts method with int[] signature"
        );
    }

    #[test]
    fn generates_int64_primitive_array() {
        let group = create_primitive_array_test_group();
        let ci = ComponentInterface::from_metadata(group).unwrap();
        let bindings = generate_bindings(&Config::default(), &ci).unwrap();

        assert!(
            bindings.contains("long[]"),
            "expected long[] in generated bindings"
        );
        assert!(
            bindings.contains("FfiConverterInt64Array"),
            "expected FfiConverterInt64Array in generated bindings"
        );
        assert!(
            bindings.contains("public static long[] processLongs(long[] data)"),
            "expected processLongs method with long[] signature"
        );
    }

    #[test]
    fn generates_int16_primitive_array() {
        let group = create_primitive_array_test_group();
        let ci = ComponentInterface::from_metadata(group).unwrap();
        let bindings = generate_bindings(&Config::default(), &ci).unwrap();

        assert!(
            bindings.contains("short[]"),
            "expected short[] in generated bindings"
        );
        assert!(
            bindings.contains("FfiConverterInt16Array"),
            "expected FfiConverterInt16Array in generated bindings"
        );
        assert!(
            bindings.contains("public static short[] processShorts(short[] data)"),
            "expected processShorts method with short[] signature"
        );
    }

    #[test]
    fn generates_boolean_primitive_array() {
        let group = create_primitive_array_test_group();
        let ci = ComponentInterface::from_metadata(group).unwrap();
        let bindings = generate_bindings(&Config::default(), &ci).unwrap();

        assert!(
            bindings.contains("boolean[]"),
            "expected boolean[] in generated bindings"
        );
        assert!(
            bindings.contains("FfiConverterBooleanArray"),
            "expected FfiConverterBooleanArray in generated bindings"
        );
        assert!(
            bindings.contains("public static boolean[] processBools(boolean[] data)"),
            "expected processBools method with boolean[] signature"
        );
    }

    #[test]
    fn does_not_generate_list_for_primitive_sequences() {
        let group = create_primitive_array_test_group();
        let ci = ComponentInterface::from_metadata(group).unwrap();
        let bindings = generate_bindings(&Config::default(), &ci).unwrap();

        // Verify that we don't generate boxed List types for primitives
        assert!(
            !bindings.contains("List<java.lang.Float>"),
            "should not contain List<java.lang.Float>"
        );
        assert!(
            !bindings.contains("List<java.lang.Double>"),
            "should not contain List<java.lang.Double>"
        );
        assert!(
            !bindings.contains("List<java.lang.Integer>"),
            "should not contain List<java.lang.Integer>"
        );
        assert!(
            !bindings.contains("List<java.lang.Long>"),
            "should not contain List<java.lang.Long>"
        );
        assert!(
            !bindings.contains("List<java.lang.Short>"),
            "should not contain List<java.lang.Short>"
        );
        assert!(
            !bindings.contains("List<java.lang.Boolean>"),
            "should not contain List<java.lang.Boolean>"
        );
    }

    #[test]
    fn android_replaces_ffm_package() {
        let mut group = MetadataGroup {
            namespace: NamespaceMetadata {
                crate_name: "test".to_string(),
                name: "test".to_string(),
            },
            namespace_docstring: None,
            items: Default::default(),
        };
        group.add_item(Metadata::Func(FnMetadata {
            orig_name: None,
            module_path: "test".to_string(),
            name: "noop".to_string(),
            is_async: false,
            inputs: vec![],
            return_type: None,
            throws: None,
            checksum: None,
            docstring: None,
        }));

        let mut ci = ComponentInterface::from_metadata(group).unwrap();
        ci.derive_ffi_funcs().unwrap();

        let android_config: Config = toml::from_str("android = true").unwrap();

        let bindings = generate_bindings(&android_config, &ci).unwrap();

        assert!(
            !bindings.contains("java.lang.foreign."),
            "android bindings should not contain java.lang.foreign"
        );
        assert!(
            bindings.contains("com.v7878.foreign."),
            "android bindings should contain com.v7878.foreign"
        );
        // MethodHandle/MethodHandles/MethodType should NOT be replaced
        assert!(
            bindings.contains("java.lang.invoke.MethodHandle"),
            "android bindings should preserve java.lang.invoke.MethodHandle"
        );
        // Standard java.lang types should NOT be replaced
        assert!(
            bindings.contains("java.lang.Exception"),
            "android bindings should preserve java.lang.Exception"
        );
    }

    #[test]
    fn trait_impl_with_submodule_path() {
        // Regression test: when a crate has multiple modules, module_path is
        // "crate_name::submodule". component_interface_for_module_path() handles
        // this by checking the local CI's crate_name first before falling back
        // to find_component_interface() for external crates.
        let submodule_path = "mycrate::inner";
        let mut group = MetadataGroup {
            namespace: NamespaceMetadata {
                crate_name: "mycrate".to_string(),
                name: "mycrate".to_string(),
            },
            namespace_docstring: None,
            items: Default::default(),
        };

        // A trait object defined in a submodule
        group.add_item(Metadata::Object(ObjectMetadata {
            orig_name: None,
            module_path: submodule_path.to_string(),
            name: "MyTrait".to_string(),
            remote: false,
            imp: ObjectImpl::Trait(TraitKind::ForeignOnly),
            docstring: None,
        }));

        // A concrete object that implements the trait, also in the submodule
        group.add_item(Metadata::Object(ObjectMetadata {
            orig_name: None,
            module_path: submodule_path.to_string(),
            name: "MyObj".to_string(),
            remote: false,
            imp: ObjectImpl::Struct,
            docstring: None,
        }));

        group.add_item(Metadata::ObjectTraitImpl(ObjectTraitImplMetadata {
            ty: Type::Object {
                module_path: submodule_path.to_string(),
                name: "MyObj".to_string(),
                imp: ObjectImpl::Struct,
            },
            trait_ty: Type::Object {
                module_path: submodule_path.to_string(),
                name: "MyTrait".to_string(),
                imp: ObjectImpl::Trait(TraitKind::ForeignOnly),
            },
        }));

        let mut ci = ComponentInterface::from_metadata(group).unwrap();
        ci.derive_ffi_funcs().unwrap();
        let bindings = generate_bindings(&Config::default(), &ci).unwrap();

        // The object should implement the trait interface
        assert!(
            bindings.contains("implements AutoCloseable, MyObjInterface, MyTrait"),
            "MyObj should implement MyTrait via trait_interface_name even with submodule path:\n{}",
            bindings
                .lines()
                .filter(|l| l.contains("MyObj") || l.contains("MyTrait"))
                .collect::<Vec<_>>()
                .join("\n")
        );
    }

    #[test]
    fn local_trait_impls_accept_submodule_module_paths() {
        let mut group = MetadataGroup {
            namespace: NamespaceMetadata {
                crate_name: "test".to_string(),
                name: "test".to_string(),
            },
            namespace_docstring: None,
            items: Default::default(),
        };
        group.add_item(Metadata::Object(ObjectMetadata {
            orig_name: None,
            module_path: "test".to_string(),
            name: "DefaultMetricsRecorder".to_string(),
            remote: false,
            imp: ObjectImpl::Struct,
            docstring: None,
        }));
        group.add_item(Metadata::CallbackInterface(CallbackInterfaceMetadata {
            module_path: "test::metrics".to_string(),
            name: "MetricsRecorder".to_string(),
            docstring: None,
        }));
        group.add_item(Metadata::ObjectTraitImpl(ObjectTraitImplMetadata {
            ty: Type::Object {
                module_path: "test".to_string(),
                name: "DefaultMetricsRecorder".to_string(),
                imp: ObjectImpl::Struct,
            },
            trait_ty: Type::CallbackInterface {
                module_path: "test::metrics".to_string(),
                name: "MetricsRecorder".to_string(),
            },
        }));

        let mut ci = ComponentInterface::from_metadata(group).unwrap();
        ci.derive_ffi_funcs().unwrap();

        let interface_name = super::filters::trait_interface_name_for(
            &Type::CallbackInterface {
                module_path: "test::metrics".to_string(),
                name: "MetricsRecorder".to_string(),
            },
            &ci,
        )
        .unwrap();
        assert_eq!(interface_name, "MetricsRecorder");

        let bindings = generate_bindings(&Config::default(), &ci).unwrap();
        assert!(
            bindings.contains("DefaultMetricsRecorderInterface, MetricsRecorder"),
            "expected local callback trait impls with submodule paths to render successfully:\n{}",
            bindings
                .lines()
                .filter(|line| line.contains("class DefaultMetricsRecorder"))
                .collect::<Vec<_>>()
                .join("\n")
        );
    }

    fn nullness_config() -> Config {
        toml::from_str("nullness_annotations = true").unwrap()
    }

    #[test]
    fn nullable_type_label_fully_qualified() {
        assert_eq!(
            super::nullable_type_label("java.lang.String"),
            "java.lang.@org.jspecify.annotations.Nullable String"
        );
    }

    #[test]
    fn nullable_type_label_unqualified() {
        assert_eq!(
            super::nullable_type_label("String"),
            "@org.jspecify.annotations.Nullable String"
        );
    }

    #[test]
    fn nullable_type_label_nested_class() {
        assert_eq!(
            super::nullable_type_label("UniffiCleaner.Cleanable"),
            "UniffiCleaner.@org.jspecify.annotations.Nullable Cleanable"
        );
    }

    #[test]
    fn nullable_type_label_generic_type() {
        assert_eq!(
            super::nullable_type_label("java.util.Map<java.lang.String, java.lang.Integer>"),
            "java.util.@org.jspecify.annotations.Nullable Map<java.lang.String, java.lang.Integer>"
        );
    }

    #[test]
    fn nullable_type_label_generic_with_nullable_inner() {
        // Simulates Optional<Map<String, Optional<Int32>>>: the inner Optional
        // is already annotated, then the outer Optional annotates the Map itself.
        assert_eq!(
            super::nullable_type_label(
                "java.util.Map<java.lang.String, java.lang.@org.jspecify.annotations.Nullable Integer>"
            ),
            "java.util.@org.jspecify.annotations.Nullable Map<java.lang.String, java.lang.@org.jspecify.annotations.Nullable Integer>"
        );
    }

    #[test]
    fn nullable_type_label_generic_unqualified() {
        assert_eq!(
            super::nullable_type_label("CompletableFuture<java.lang.String>"),
            "@org.jspecify.annotations.Nullable CompletableFuture<java.lang.String>"
        );
    }

    fn test_group() -> MetadataGroup {
        MetadataGroup {
            namespace: NamespaceMetadata {
                crate_name: "test".to_string(),
                name: "test".to_string(),
            },
            namespace_docstring: None,
            items: Default::default(),
        }
    }

    #[test]
    fn nullness_annotations_disabled_by_default() {
        let mut group = test_group();
        group.add_item(Metadata::Func(FnMetadata {
            orig_name: None,
            module_path: "test".to_string(),
            name: "maybe_string".to_string(),
            is_async: false,
            inputs: vec![FnParamMetadata {
                name: "input".to_string(),
                ty: Type::String,
                pass_by: PassBy::Value,
                optional: false,
                default: None,
            }],
            return_type: Some(Type::Optional {
                inner_type: Box::new(Type::String),
            }),
            throws: None,
            checksum: None,
            docstring: None,
        }));
        let ci = ComponentInterface::from_metadata(group).unwrap();
        let bindings = generate_bindings(&Config::default(), &ci).unwrap();
        assert!(
            !bindings.contains("@org.jspecify.annotations.NullMarked"),
            "should not contain @NullMarked when disabled"
        );
        assert!(
            !bindings.contains("@org.jspecify.annotations.Nullable"),
            "should not contain @Nullable when disabled"
        );
    }

    #[test]
    fn nullness_function_with_optional_param_and_return() {
        let mut group = test_group();
        group.add_item(Metadata::Func(FnMetadata {
            orig_name: None,
            module_path: "test".to_string(),
            name: "foo".to_string(),
            is_async: false,
            inputs: vec![
                FnParamMetadata {
                    name: "required".to_string(),
                    ty: Type::String,
                    pass_by: PassBy::Value,
                    optional: false,
                    default: None,
                },
                FnParamMetadata {
                    name: "optional".to_string(),
                    ty: Type::Optional {
                        inner_type: Box::new(Type::String),
                    },
                    pass_by: PassBy::Value,
                    optional: false,
                    default: None,
                },
            ],
            return_type: Some(Type::Optional {
                inner_type: Box::new(Type::Int32),
            }),
            throws: None,
            checksum: None,
            docstring: None,
        }));
        let ci = ComponentInterface::from_metadata(group).unwrap();
        let bindings = generate_bindings(&nullness_config(), &ci).unwrap();
        assert!(
            bindings.contains("java.lang.@org.jspecify.annotations.Nullable Integer"),
            "return type should be @Nullable Integer"
        );
        assert!(
            bindings.contains("java.lang.@org.jspecify.annotations.Nullable String optional"),
            "optional param should be @Nullable String"
        );
        // The required param should NOT have @Nullable
        assert!(
            bindings.contains(
                "java.lang.String required, java.lang.@org.jspecify.annotations.Nullable"
            ),
            "required param should not have @Nullable"
        );
    }

    #[test]
    fn nullness_record_with_optional_field() {
        let mut group = test_group();
        group.add_item(Metadata::Record(RecordMetadata {
            orig_name: None,
            module_path: "test".to_string(),
            name: "Person".to_string(),
            remote: false,
            fields: vec![
                FieldMetadata {
                    orig_name: None,
                    name: "name".to_string(),
                    ty: Type::String,
                    default: None,
                    docstring: None,
                },
                FieldMetadata {
                    orig_name: None,
                    name: "nickname".to_string(),
                    ty: Type::Optional {
                        inner_type: Box::new(Type::String),
                    },
                    default: None,
                    docstring: None,
                },
            ],
            docstring: None,
        }));
        // Need a function to make the record reachable
        group.add_item(Metadata::Func(FnMetadata {
            orig_name: None,
            module_path: "test".to_string(),
            name: "get_person".to_string(),
            is_async: false,
            inputs: vec![],
            return_type: Some(Type::Record {
                module_path: "test".to_string(),
                name: "Person".to_string(),
            }),
            throws: None,
            checksum: None,
            docstring: None,
        }));
        let ci = ComponentInterface::from_metadata(group).unwrap();
        let bindings = generate_bindings(&nullness_config(), &ci).unwrap();
        assert!(
            bindings
                .contains("private java.lang.@org.jspecify.annotations.Nullable String nickname"),
            "optional field should have @Nullable:\n{}",
            bindings
                .lines()
                .filter(|l| l.contains("nickname"))
                .collect::<Vec<_>>()
                .join("\n")
        );
        // Non-optional field should NOT have @Nullable
        assert!(
            !bindings.contains("java.lang.@org.jspecify.annotations.Nullable String name"),
            "non-optional field should not have @Nullable"
        );
    }

    #[test]
    fn nullness_immutable_record_with_optional_field() {
        let mut group = test_group();
        group.add_item(Metadata::Record(RecordMetadata {
            orig_name: None,
            module_path: "test".to_string(),
            name: "Person".to_string(),
            remote: false,
            fields: vec![
                FieldMetadata {
                    orig_name: None,
                    name: "name".to_string(),
                    ty: Type::String,
                    default: None,
                    docstring: None,
                },
                FieldMetadata {
                    orig_name: None,
                    name: "nickname".to_string(),
                    ty: Type::Optional {
                        inner_type: Box::new(Type::String),
                    },
                    default: None,
                    docstring: None,
                },
            ],
            docstring: None,
        }));
        group.add_item(Metadata::Func(FnMetadata {
            orig_name: None,
            module_path: "test".to_string(),
            name: "get_person".to_string(),
            is_async: false,
            inputs: vec![],
            return_type: Some(Type::Record {
                module_path: "test".to_string(),
                name: "Person".to_string(),
            }),
            throws: None,
            checksum: None,
            docstring: None,
        }));
        let ci = ComponentInterface::from_metadata(group).unwrap();
        let config: Config =
            toml::from_str("nullness_annotations = true\ngenerate_immutable_records = true")
                .unwrap();
        let bindings = generate_bindings(&config, &ci).unwrap();
        assert!(
            bindings.contains("java.lang.@org.jspecify.annotations.Nullable String nickname"),
            "immutable record should have @Nullable on optional component:\n{}",
            bindings
                .lines()
                .filter(|l| l.contains("nickname"))
                .collect::<Vec<_>>()
                .join("\n")
        );
        assert!(
            !bindings.contains("java.lang.@org.jspecify.annotations.Nullable String name"),
            "non-optional component should not have @Nullable"
        );
    }

    #[test]
    fn nullness_object_method_with_optional_param() {
        let mut group = test_group();
        group.add_item(Metadata::Object(ObjectMetadata {
            orig_name: None,
            module_path: "test".to_string(),
            name: "MyObj".to_string(),
            remote: false,
            imp: ObjectImpl::Struct,
            docstring: None,
        }));
        group.add_item(Metadata::Method(MethodMetadata {
            orig_name: None,
            module_path: "test".to_string(),
            self_name: "MyObj".to_string(),
            name: "do_thing".to_string(),
            is_async: false,
            inputs: vec![FnParamMetadata {
                name: "input".to_string(),
                ty: Type::Optional {
                    inner_type: Box::new(Type::String),
                },
                pass_by: PassBy::Value,
                optional: false,
                default: None,
            }],
            return_type: None,
            throws: None,
            takes_self_by_arc: false,
            checksum: None,
            docstring: None,
        }));
        let mut ci = ComponentInterface::from_metadata(group).unwrap();
        ci.derive_ffi_funcs().unwrap();
        let bindings = generate_bindings(&nullness_config(), &ci).unwrap();
        assert!(
            bindings.contains("java.lang.@org.jspecify.annotations.Nullable String input"),
            "object method param should have @Nullable:\n{}",
            bindings
                .lines()
                .filter(|l| l.contains("doThing"))
                .collect::<Vec<_>>()
                .join("\n")
        );
    }

    #[test]
    fn nullness_object_cleanable_field_annotated() {
        let mut group = test_group();
        group.add_item(Metadata::Object(ObjectMetadata {
            orig_name: None,
            module_path: "test".to_string(),
            name: "MyObj".to_string(),
            remote: false,
            imp: ObjectImpl::Struct,
            docstring: None,
        }));
        let mut ci = ComponentInterface::from_metadata(group).unwrap();
        ci.derive_ffi_funcs().unwrap();
        let bindings = generate_bindings(&nullness_config(), &ci).unwrap();
        assert!(
            bindings
                .contains("UniffiCleaner.@org.jspecify.annotations.Nullable Cleanable cleanable"),
            "cleanable field should have @Nullable when annotations enabled:\n{}",
            bindings
                .lines()
                .filter(|l| l.contains("cleanable"))
                .collect::<Vec<_>>()
                .join("\n")
        );
    }

    #[test]
    fn nullness_object_cleanable_field_not_annotated_by_default() {
        let mut group = test_group();
        group.add_item(Metadata::Object(ObjectMetadata {
            orig_name: None,
            module_path: "test".to_string(),
            name: "MyObj".to_string(),
            remote: false,
            imp: ObjectImpl::Struct,
            docstring: None,
        }));
        let mut ci = ComponentInterface::from_metadata(group).unwrap();
        ci.derive_ffi_funcs().unwrap();
        let bindings = generate_bindings(&Config::default(), &ci).unwrap();
        assert!(
            bindings.contains("UniffiCleaner.Cleanable cleanable"),
            "cleanable field should not have @Nullable by default"
        );
        assert!(
            !bindings.contains("UniffiCleaner.@org.jspecify.annotations.Nullable Cleanable"),
            "cleanable field should not have @Nullable when annotations disabled"
        );
    }

    #[test]
    fn nullness_enum_variant_with_optional_field() {
        let mut group = test_group();
        group.add_item(Metadata::Enum(EnumMetadata {
            orig_name: None,
            module_path: "test".to_string(),
            name: "MyEnum".to_string(),
            shape: EnumShape::Enum,
            remote: false,
            variants: vec![VariantMetadata {
                orig_name: None,
                name: "WithOptional".to_string(),
                discr: None,
                fields: vec![FieldMetadata {
                    orig_name: None,
                    name: "value".to_string(),
                    ty: Type::Optional {
                        inner_type: Box::new(Type::String),
                    },
                    default: None,
                    docstring: None,
                }],
                docstring: None,
            }],
            discr_type: None,
            non_exhaustive: false,
            docstring: None,
        }));
        group.add_item(Metadata::Func(FnMetadata {
            orig_name: None,
            module_path: "test".to_string(),
            name: "get_enum".to_string(),
            is_async: false,
            inputs: vec![],
            return_type: Some(Type::Enum {
                module_path: "test".to_string(),
                name: "MyEnum".to_string(),
            }),
            throws: None,
            checksum: None,
            docstring: None,
        }));
        let ci = ComponentInterface::from_metadata(group).unwrap();
        let bindings = generate_bindings(&nullness_config(), &ci).unwrap();
        assert!(
            bindings.contains("java.lang.@org.jspecify.annotations.Nullable String value"),
            "enum variant optional field should have @Nullable on the field declaration:\n{}",
            bindings
                .lines()
                .filter(|l| l.contains("value"))
                .collect::<Vec<_>>()
                .join("\n")
        );
    }

    #[test]
    fn nullness_error_variant_with_optional_field() {
        let mut group = test_group();
        group.add_item(Metadata::Enum(EnumMetadata {
            orig_name: None,
            module_path: "test".to_string(),
            name: "MyError".to_string(),
            shape: EnumShape::Error { flat: false },
            remote: false,
            variants: vec![VariantMetadata {
                orig_name: None,
                name: "BadInput".to_string(),
                discr: None,
                fields: vec![FieldMetadata {
                    orig_name: None,
                    name: "detail".to_string(),
                    ty: Type::Optional {
                        inner_type: Box::new(Type::String),
                    },
                    default: None,
                    docstring: None,
                }],
                docstring: None,
            }],
            discr_type: None,
            non_exhaustive: false,
            docstring: None,
        }));
        group.add_item(Metadata::Func(FnMetadata {
            orig_name: None,
            module_path: "test".to_string(),
            name: "do_stuff".to_string(),
            is_async: false,
            inputs: vec![],
            return_type: None,
            throws: Some(Type::Enum {
                module_path: "test".to_string(),
                name: "MyError".to_string(),
            }),
            checksum: None,
            docstring: None,
        }));
        let ci = ComponentInterface::from_metadata(group).unwrap();
        let bindings = generate_bindings(&nullness_config(), &ci).unwrap();
        assert!(
            bindings.contains("java.lang.@org.jspecify.annotations.Nullable String detail"),
            "error variant optional field should have @Nullable on the field declaration:\n{}",
            bindings
                .lines()
                .filter(|l| l.contains("detail"))
                .collect::<Vec<_>>()
                .join("\n")
        );
    }

    #[test]
    fn nullness_async_function_with_optional_return() {
        let mut group = test_group();
        group.add_item(Metadata::Func(FnMetadata {
            orig_name: None,
            module_path: "test".to_string(),
            name: "fetch".to_string(),
            is_async: true,
            inputs: vec![],
            return_type: Some(Type::Optional {
                inner_type: Box::new(Type::String),
            }),
            throws: None,
            checksum: None,
            docstring: None,
        }));
        let ci = ComponentInterface::from_metadata(group).unwrap();
        let bindings = generate_bindings(&nullness_config(), &ci).unwrap();
        assert!(
            bindings
                .contains("CompletableFuture<java.lang.@org.jspecify.annotations.Nullable String>"),
            "async optional return should be CompletableFuture<@Nullable String>:\n{}",
            bindings
                .lines()
                .filter(|l| l.contains("fetch"))
                .collect::<Vec<_>>()
                .join("\n")
        );
    }

    #[test]
    fn nullness_non_optional_types_never_nullable() {
        let mut group = test_group();
        group.add_item(Metadata::Func(FnMetadata {
            orig_name: None,
            module_path: "test".to_string(),
            name: "identity".to_string(),
            is_async: false,
            inputs: vec![
                FnParamMetadata {
                    name: "s".to_string(),
                    ty: Type::String,
                    pass_by: PassBy::Value,
                    optional: false,
                    default: None,
                },
                FnParamMetadata {
                    name: "i".to_string(),
                    ty: Type::Int32,
                    pass_by: PassBy::Value,
                    optional: false,
                    default: None,
                },
                FnParamMetadata {
                    name: "b".to_string(),
                    ty: Type::Boolean,
                    pass_by: PassBy::Value,
                    optional: false,
                    default: None,
                },
            ],
            return_type: Some(Type::String),
            throws: None,
            checksum: None,
            docstring: None,
        }));
        let ci = ComponentInterface::from_metadata(group).unwrap();
        let bindings = generate_bindings(&nullness_config(), &ci).unwrap();
        assert!(
            !bindings.contains("@org.jspecify.annotations.Nullable"),
            "non-optional types should never have @Nullable"
        );
    }

    #[test]
    fn nullness_nested_optional_in_map_value() {
        let mut group = test_group();
        group.add_item(Metadata::Func(FnMetadata {
            orig_name: None,
            module_path: "test".to_string(),
            name: "process_map".to_string(),
            is_async: false,
            inputs: vec![FnParamMetadata {
                name: "data".to_string(),
                ty: Type::Map {
                    key_type: Box::new(Type::String),
                    value_type: Box::new(Type::Optional {
                        inner_type: Box::new(Type::Int32),
                    }),
                },
                pass_by: PassBy::Value,
                optional: false,
                default: None,
            }],
            return_type: None,
            throws: None,
            checksum: None,
            docstring: None,
        }));
        let ci = ComponentInterface::from_metadata(group).unwrap();
        let bindings = generate_bindings(&nullness_config(), &ci).unwrap();
        assert!(
            bindings.contains("java.util.Map<java.lang.String, java.lang.@org.jspecify.annotations.Nullable Integer>"),
            "map with optional value should have @Nullable on value type:\n{}",
            bindings.lines().filter(|l| l.contains("processMap")).collect::<Vec<_>>().join("\n")
        );
    }

    #[test]
    fn nullness_nested_optional_in_list() {
        let mut group = test_group();
        group.add_item(Metadata::Func(FnMetadata {
            orig_name: None,
            module_path: "test".to_string(),
            name: "process_list".to_string(),
            is_async: false,
            inputs: vec![FnParamMetadata {
                name: "data".to_string(),
                ty: Type::Sequence {
                    inner_type: Box::new(Type::Optional {
                        inner_type: Box::new(Type::String),
                    }),
                },
                pass_by: PassBy::Value,
                optional: false,
                default: None,
            }],
            return_type: None,
            throws: None,
            checksum: None,
            docstring: None,
        }));
        let ci = ComponentInterface::from_metadata(group).unwrap();
        let bindings = generate_bindings(&nullness_config(), &ci).unwrap();
        assert!(
            bindings
                .contains("java.util.List<java.lang.@org.jspecify.annotations.Nullable String>"),
            "list with optional element should have @Nullable on element type:\n{}",
            bindings
                .lines()
                .filter(|l| l.contains("processList"))
                .collect::<Vec<_>>()
                .join("\n")
        );
    }

    #[test]
    fn borrowed_bytes_on_a_callback_method_is_rejected() {
        // Without this the vtable carries a ForeignBytes that Java has no way to lift, and the
        // generated bindings read a pointer they never owned.
        for pass_by in [PassBy::ref_(), PassBy::MutRef] {
            let mut group = MetadataGroup {
                namespace: NamespaceMetadata {
                    crate_name: "test".to_string(),
                    name: "test".to_string(),
                },
                namespace_docstring: None,
                items: Default::default(),
            };
            group.add_item(Metadata::CallbackInterface(CallbackInterfaceMetadata {
                module_path: "test".to_string(),
                name: "Sink".to_string(),
                docstring: None,
            }));
            group.add_item(Metadata::TraitMethod(TraitMethodMetadata {
                orig_name: None,
                module_path: "test".to_string(),
                trait_name: "Sink".to_string(),
                index: 0,
                name: "write".to_string(),
                is_async: false,
                inputs: vec![FnParamMetadata {
                    name: "data".to_string(),
                    ty: Type::Bytes,
                    pass_by,
                    optional: false,
                    default: None,
                }],
                return_type: None,
                throws: None,
                takes_self_by_arc: false,
                checksum: None,
                docstring: None,
            }));

            let mut ci = ComponentInterface::from_metadata(group).unwrap();
            ci.derive_ffi_funcs().unwrap();

            let Err(err) = generate_bindings(&Config::default(), &ci) else {
                panic!("{pass_by:?} bytes on a callback method should not generate");
            };
            let msg = err.to_string();
            assert!(msg.contains("Sink.write"), "should name the method: {msg}");
            assert!(msg.contains("data"), "should name the argument: {msg}");
        }
    }

    #[test]
    fn callback_interface_helpers_use_class_style_names() {
        let mut group = MetadataGroup {
            namespace: NamespaceMetadata {
                crate_name: "test".to_string(),
                name: "test".to_string(),
            },
            namespace_docstring: None,
            items: Default::default(),
        };
        group.add_item(Metadata::CallbackInterface(CallbackInterfaceMetadata {
            module_path: "test".to_string(),
            name: "Histogram".to_string(),
            docstring: None,
        }));
        group.add_item(Metadata::TraitMethod(TraitMethodMetadata {
            orig_name: None,
            module_path: "test".to_string(),
            trait_name: "Histogram".to_string(),
            index: 0,
            name: "record".to_string(),
            is_async: false,
            inputs: vec![FnParamMetadata {
                name: "value".to_string(),
                ty: Type::Float64,
                pass_by: PassBy::Value,
                optional: false,
                default: None,
            }],
            return_type: None,
            throws: None,
            takes_self_by_arc: false,
            checksum: None,
            docstring: None,
        }));

        let mut ci = ComponentInterface::from_metadata(group).unwrap();
        ci.derive_ffi_funcs().unwrap();

        let bindings = generate_bindings(&Config::default(), &ci).unwrap();

        assert!(
            bindings.contains("public void record(double value);"),
            "expected callback interface API to preserve the Rust method name:\n{}",
            bindings
                .lines()
                .filter(|l| l.contains("double value"))
                .collect::<Vec<_>>()
                .join("\n")
        );
        assert!(
            bindings.contains("public static final class RecordCallback implements UniffiCallbackInterfaceHistogramMethod0.Fn"),
            "expected callback helper class to use a Java class-style name:\n{}",
            bindings
                .lines()
                .filter(|l| l.contains("implements UniffiCallbackInterfaceHistogramMethod0.Fn"))
                .collect::<Vec<_>>()
                .join("\n")
        );
        assert!(
            bindings.contains("RecordCallback.INSTANCE"),
            "expected generated callback helper references to use the renamed helper class:\n{}",
            bindings
                .lines()
                .filter(|l| l.contains(".INSTANCE"))
                .collect::<Vec<_>>()
                .join("\n")
        );
        assert!(
            !bindings.contains("public static class record implements"),
            "unexpected lowercase helper class leaked into generated bindings:\n{}",
            bindings
                .lines()
                .filter(|l| l.contains("class record"))
                .collect::<Vec<_>>()
                .join("\n")
        );
    }

    #[test]
    fn docstring_cannot_end_or_corrupt_its_comment() {
        let mut group = MetadataGroup {
            namespace: NamespaceMetadata {
                crate_name: "test".to_string(),
                name: "test".to_string(),
            },
            namespace_docstring: None,
            items: Default::default(),
        };
        group.add_item(Metadata::Func(FnMetadata {
            orig_name: None,
            module_path: "test".to_string(),
            name: "documented".to_string(),
            is_async: false,
            inputs: vec![],
            return_type: None,
            throws: None,
            checksum: None,
            docstring: Some("closes */ early, then C:\\users".to_string()),
        }));
        let ci = ComponentInterface::from_metadata(group).unwrap();

        let bindings = generate_bindings(&Config::default(), &ci).unwrap();

        assert!(
            bindings.contains("early, then C:"),
            "the docstring should still be rendered"
        );
        assert!(
            !bindings.contains("closes */"),
            "`*/` in a docstring would end the Javadoc comment"
        );
        assert!(
            !bindings.contains("\\users"),
            "`\\u` in a docstring is an invalid unicode escape to javac"
        );
    }

    fn trait_method(trait_name: &str, index: u32, name: &str) -> TraitMethodMetadata {
        TraitMethodMetadata {
            orig_name: None,
            module_path: "test".to_string(),
            trait_name: trait_name.to_string(),
            index,
            name: name.to_string(),
            is_async: false,
            inputs: vec![],
            return_type: None,
            throws: None,
            takes_self_by_arc: false,
            checksum: None,
            docstring: None,
        }
    }

    fn trait_object(name: &str, kind: TraitKind) -> ObjectMetadata {
        ObjectMetadata {
            orig_name: None,
            module_path: "test".to_string(),
            name: name.to_string(),
            remote: false,
            imp: ObjectImpl::Trait(kind),
            docstring: None,
        }
    }

    #[test]
    fn excluding_a_method_java_implements_is_rejected() {
        // With a slot missing, Rust calls the wrong Java method or reads past the end of the
        // vtable.
        let mut group = test_group();
        group.add_item(Metadata::CallbackInterface(CallbackInterfaceMetadata {
            module_path: "test".to_string(),
            name: "Sink".to_string(),
            docstring: None,
        }));
        group.add_item(Metadata::Object(trait_object("Source", TraitKind::Both)));
        group.add_item(Metadata::TraitMethod(trait_method("Sink", 0, "drain_now")));
        group.add_item(Metadata::TraitMethod(trait_method(
            "Source",
            0,
            "drain_now",
        )));
        let mut ci = ComponentInterface::from_metadata(group).unwrap();
        let config: Config =
            toml::from_str(r#"exclude = ["Sink.drain_now", "Source.drain_now"]"#).unwrap();

        let Err(err) = config.apply_exclusions(&mut ci) else {
            panic!("excluding a method Java implements should not generate");
        };

        let msg = err.to_string();
        assert!(
            msg.contains("Sink.drain_now"),
            "should name the callback interface method: {msg}"
        );
        assert!(
            msg.contains("Source.drain_now"),
            "should name the trait method: {msg}"
        );
    }

    #[test]
    fn excluding_a_method_of_a_rust_only_trait_removes_it() {
        let mut group = test_group();
        group.add_item(Metadata::Object(trait_object(
            "Source",
            TraitKind::RustOnly,
        )));
        group.add_item(Metadata::TraitMethod(trait_method(
            "Source",
            0,
            "drain_now",
        )));
        group.add_item(Metadata::TraitMethod(trait_method(
            "Source",
            1,
            "keep_open",
        )));
        let mut ci = ComponentInterface::from_metadata(group).unwrap();
        let config: Config = toml::from_str(r#"exclude = ["Source.drain_now"]"#).unwrap();

        config.apply_exclusions(&mut ci).unwrap();
        ci.derive_ffi_funcs().unwrap();
        let bindings = generate_bindings(&config, &ci).unwrap();

        assert!(
            !bindings.contains("drainNow"),
            "the excluded method should not be generated"
        );
        assert!(
            bindings.contains("keepOpen"),
            "the other method should still be generated"
        );
    }

    #[test]
    fn excluded_type_leaves_no_converter_for_its_optional() {
        // The converter for a leftover `Option<Hidden>` names a class that is no longer
        // generated.
        let mut group = test_group();
        group.add_item(Metadata::Record(RecordMetadata {
            orig_name: None,
            module_path: "test".to_string(),
            name: "Hidden".to_string(),
            remote: false,
            fields: vec![field("x", Type::Int32)],
            docstring: None,
        }));
        group.add_item(Metadata::Func(FnMetadata {
            orig_name: None,
            module_path: "test".to_string(),
            name: "find_hidden".to_string(),
            is_async: false,
            inputs: vec![],
            return_type: Some(Type::Optional {
                inner_type: Box::new(Type::Record {
                    module_path: "test".to_string(),
                    name: "Hidden".to_string(),
                }),
            }),
            throws: None,
            checksum: None,
            docstring: None,
        }));
        let mut ci = ComponentInterface::from_metadata(group).unwrap();
        let config: Config = toml::from_str(r#"exclude = ["Hidden", "find_hidden"]"#).unwrap();

        config.apply_exclusions(&mut ci).unwrap();
        ci.derive_ffi_funcs().unwrap();
        let bindings = generate_bindings(&config, &ci).unwrap();

        assert!(
            !bindings.contains("Hidden"),
            "an excluded type should not be referenced:\n{}",
            bindings
                .lines()
                .filter(|l| l.contains("Hidden"))
                .collect::<Vec<_>>()
                .join("\n")
        );
    }
}
