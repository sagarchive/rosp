//! `AndroidManifest.xml`, reduced to what the platform acts on.

use crate::bytes::invalid;
use crate::res::{Element, ResourceTable, Value};
use alloc::{format, string::String, vec::Vec};
use rosp_contracts::Result;

const LABEL: u32 = 0x0101_0001;
const NAME: u32 = 0x0101_0003;
const MIN_SDK: u32 = 0x0101_020c;
const VERSION_CODE: u32 = 0x0101_021b;
const VERSION_NAME: u32 = 0x0101_021c;
const TARGET_SDK: u32 = 0x0101_0270;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Manifest {
    pub package: String,
    pub label: String,
    pub version_code: i32,
    pub version_name: String,
    pub min_sdk: i32,
    pub target_sdk: i32,
    pub permissions: Vec<String>,
    /// Fully qualified activity class names.
    pub activities: Vec<String>,
    /// The activity with a MAIN/LAUNCHER intent filter.
    pub launcher: Option<String>,
}

impl Manifest {
    pub fn from_xml(root: &Element, res: &ResourceTable) -> Result<Self> {
        if root.name != "manifest" {
            return Err(invalid("AndroidManifest.xml", "root is not <manifest>"));
        }
        let text = |e: &Element, id: u32| -> Option<String> {
            res.deref(e.attr(id)?).as_str().map(String::from)
        };
        let int = |e: &Element, id: u32| res.deref(e.attr(id)?).as_int();

        let package = root
            .named("package")
            .and_then(Value::as_str)
            .filter(|p| valid_package(p))
            .ok_or(invalid("package", "missing or malformed"))?;
        let mut manifest = Manifest {
            package: package.into(),
            label: package.into(),
            version_code: int(root, VERSION_CODE).unwrap_or(0),
            version_name: text(root, VERSION_NAME).unwrap_or_default(),
            min_sdk: 1,
            ..Manifest::default()
        };
        for sdk in root.children_named("uses-sdk") {
            manifest.min_sdk = int(sdk, MIN_SDK).unwrap_or(1);
            manifest.target_sdk = int(sdk, TARGET_SDK).unwrap_or(manifest.min_sdk);
        }
        manifest.permissions = root
            .children_named("uses-permission")
            .filter_map(|p| text(p, NAME))
            .collect();

        for app in root.children_named("application") {
            if let Some(label) = text(app, LABEL) {
                manifest.label = label;
            }
            for activity in app.children_named("activity") {
                let name = text(activity, NAME).ok_or(invalid("activity", "has no name"))?;
                let name = match name.find('.') {
                    Some(0) => format!("{package}{name}"),
                    None => format!("{package}.{name}"),
                    Some(_) => name,
                };
                let is_launcher = activity.children_named("intent-filter").any(|filter| {
                    let has = |tag: &str, want: &str| {
                        filter
                            .children
                            .iter()
                            .any(|c| c.name == tag && text(c, NAME).as_deref() == Some(want))
                    };
                    has("action", "android.intent.action.MAIN")
                        && has("category", "android.intent.category.LAUNCHER")
                });
                if is_launcher && manifest.launcher.is_none() {
                    manifest.launcher = Some(name.clone());
                }
                manifest.activities.push(name);
            }
        }
        Ok(manifest)
    }
}

fn valid_package(name: &str) -> bool {
    name.contains('.')
        && name.split('.').all(|part| {
            part.starts_with(|c: char| c.is_ascii_alphabetic())
                && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        })
}
