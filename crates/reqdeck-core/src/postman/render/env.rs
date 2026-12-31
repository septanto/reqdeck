use super::super::{PostmanCollection, PostmanEnvironment, parse::PostmanVariable};
use crate::{
    env,
    importer::{ENV_SECRET_GUIDANCE_FOOTER, collapse_whitespace},
};
use std::{collections::HashMap, path::Path};

pub(super) fn render_env_file(
    collection: &PostmanCollection,
    environment: Option<&PostmanEnvironment>,
    env_path: &Path,
    blank_secrets: bool,
    warnings: &mut Vec<String>,
) -> String {
    let mut out = String::new();
    let title = collapse_whitespace(&collection.name);
    match environment {
        Some(env_doc) => {
            let env_name = collapse_whitespace(&env_doc.name);
            out.push_str(&format!(
                "# Imported from Postman collection '{title}' + environment '{env_name}'\n"
            ));
        }
        None => {
            out.push_str(&format!("# Imported from Postman collection '{title}'\n"));
        }
    }

    // Merge collection variables and optional Postman environment variables (environment wins,
    // while preserving `is_secret` if either source marks the variable as secret).
    let mut order: Vec<String> = Vec::new();
    let mut merged: HashMap<String, PostmanVariable> = HashMap::new();
    let merge_var = |order: &mut Vec<String>,
                     merged: &mut HashMap<String, PostmanVariable>,
                     var: &PostmanVariable| {
        if let Some(prev) = merged.get(var.key.as_str()) {
            let mut next = var.clone();
            next.is_secret = prev.is_secret || var.is_secret;
            merged.insert(var.key.clone(), next);
        } else {
            order.push(var.key.clone());
            merged.insert(var.key.clone(), var.clone());
        }
    };
    for var in &collection.variables {
        merge_var(&mut order, &mut merged, var);
    }
    if let Some(env_doc) = environment {
        for var in &env_doc.values {
            merge_var(&mut order, &mut merged, var);
        }
    }

    let mut blanked_secrets = 0usize;
    if order.is_empty() {
        out.push_str("# No variables defined in the imported Postman file(s).\n");
    } else {
        out.push('\n');
        for key in order {
            let var = &merged[&key];
            let is_secret = var.is_secret || env::is_secret_name(&var.key);
            let should_blank =
                blank_secrets && is_secret && !var.value.is_empty() && !var.value.contains("{{");

            let (rendered_val, unrepresentable) = if should_blank {
                blanked_secrets += 1;
                (String::new(), false)
            } else {
                match format_env_value(&var.key, &var.value, warnings) {
                    EnvValueResult::Valid(val) => (val, false),
                    EnvValueResult::Unrepresentable(val) => (val, true),
                }
            };

            if !env::is_valid_name(&var.key) {
                warnings.push(format!(
                    "Variable '{}' is not a valid ReqDeck identifier and was commented out in {}",
                    collapse_whitespace(&var.key),
                    crate::fs_safe::format_posix_path(env_path)
                ));
                out.push_str(&format!(
                    "# {}={}\n",
                    collapse_whitespace(&var.key),
                    rendered_val
                ));
                continue;
            }

            if var.enabled && !unrepresentable {
                out.push_str(&format!("{}={}\n", var.key, rendered_val));
            } else {
                out.push_str(&format!("# {}={}\n", var.key, rendered_val));
            }
        }
    }

    if blanked_secrets > 0 {
        let noun = if blanked_secrets == 1 {
            "value"
        } else {
            "values"
        };
        warnings.push(format!(
            "Blanked {blanked_secrets} secret-named variable {noun} in {}",
            crate::fs_safe::format_posix_path(env_path)
        ));
    }

    out.push_str(ENV_SECRET_GUIDANCE_FOOTER);
    out
}

enum EnvValueResult {
    Valid(String),
    Unrepresentable(String),
}

fn format_env_value(key: &str, raw: &str, warnings: &mut Vec<String>) -> EnvValueResult {
    let mut clean = if raw.contains('\n') || raw.contains('\r') {
        warnings.push(format!(
            "Multiline variable '{key}' had newlines replaced with spaces in the generated .env file"
        ));
        raw.replace("\r\n", " ").replace(['\r', '\n'], " ")
    } else {
        raw.to_owned()
    };
    if clean.contains('\0') {
        warnings.push(format!(
            "Variable '{key}' contained NUL bytes which were removed in the generated .env file"
        ));
        clean.retain(|ch| ch != '\0');
    }

    if clean.is_empty() {
        return EnvValueResult::Valid(String::new());
    }
    let needs_quotes = clean.starts_with(char::is_whitespace)
        || clean.ends_with(char::is_whitespace)
        || clean.starts_with(['"', '\'']);
    if !needs_quotes {
        EnvValueResult::Valid(clean)
    } else if !clean.contains('"') {
        EnvValueResult::Valid(format!("\"{clean}\""))
    } else if !clean.contains('\'') {
        EnvValueResult::Valid(format!("'{clean}'"))
    } else {
        warnings.push(format!(
            "Variable '{key}' contains both single and double quotes and cannot be validly quoted in .env; commented out"
        ));
        EnvValueResult::Unrepresentable(clean)
    }
}
