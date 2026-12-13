//! Serde's internally tagged enums describe each allowed call in one place.
//! Schemars represents these as a top-level oneOf. MCP needs an object root,
//! and many clients build forms from just its properties and required fields.
//! Lift common fields to that root and keep the exact per-action restrictions
//! in dependentSchemas. Group actions with identical arguments to keep the
//! catalogue small.

use std::{collections::BTreeMap, sync::Arc};

use rmcp::model::JsonObject;
use schemars::{
    JsonSchema, Schema,
    generate::{Contract, SchemaSettings},
    transform::{RecursiveTransform, transform_subschemas},
};
use serde_json::{Map, Value, json};

// The crate's public types include extensive Rust documentation and wire
// evidence. Keep tool schemas focused on the operator-facing field help.
pub(super) fn generate<T: JsonSchema>(contract: Contract) -> Arc<JsonObject> {
    let input = contract.is_deserialize();
    let mut schema = SchemaSettings::draft2020_12()
        .with(|settings| {
            // These types are nonrecursive. Hosts can use just the properties.
            settings.inline_subschemas = true;
            settings.meta_schema = None;
            settings.contract = contract;
        })
        .with_transform(RecursiveTransform(|schema: &mut Schema| {
            schema.remove("title");
            if let Some(Value::String(doc)) = schema.get("description")
                && doc.contains(['\n', '`'])
            {
                schema.remove("description");
            }
            // Schemars emits one const branch per documented enum variant.
            // Present the same choices as a simple string enum.
            if let Some(Value::Array(variants)) = schema.get("oneOf")
                && let Some(values) = variants
                    .iter()
                    .map(|v| v.get("const")?.as_str().map(str::to_owned))
                    .collect::<Option<Vec<_>>>()
            {
                schema.remove("oneOf");
                schema.insert("type".into(), "string".into());
                schema.insert("enum".into(), values.into());
            }
        }))
        .into_generator()
        .into_root_schema_for::<T>();
    if input {
        arguments(&mut schema);
    } else {
        // A flattened request can carry an input-only example into a reply.
        schema.remove("examples");
    }
    let root = schema.ensure_object();
    // Even a tool with no arguments has a discoverable empty form.
    root.entry("properties").or_insert_with(|| json!({}));
    Arc::new(std::mem::take(root))
}

// Optional arguments are omitted. A supplied selector always has the same
// type, even when different actions have different required fields. This
// also keeps a null input from silently selecting the default live bus.
fn arguments(schema: &mut Schema) {
    transform_subschemas(&mut arguments, schema);
    if let Some(Value::Array(types)) = schema.get_mut("type") {
        types.retain(|ty| ty != "null");
        if let [ty] = types.as_mut_slice() {
            let ty = ty.take();
            schema.insert("type".into(), ty);
        }
    }
    if let Some(Value::Array(choices)) = schema.get_mut("enum") {
        choices.retain(|choice| !choice.is_null());
    }
    if let Some(Value::Array(shapes)) = schema.get_mut("anyOf") {
        shapes.retain(|shape| shape["type"] != "null");
        shapes.dedup();
        if let [Value::Object(only)] = shapes.as_mut_slice() {
            let fields = std::mem::take(only);
            schema.remove("anyOf");
            for (name, field) in fields {
                schema.ensure_object().entry(name).or_insert(field);
            }
        }
    }
}

pub(super) fn section(schema: &mut Schema) {
    tagged(schema, "section");
}

pub(super) fn action(schema: &mut Schema) {
    tagged(schema, "action");
}

pub(super) fn source(schema: &mut Schema) {
    tagged(schema, "source");
}

pub(super) fn effect(schema: &mut Schema) {
    tagged(schema, "effect");
}

fn tagged(schema: &mut Schema, tag: &str) {
    schema.insert("type".into(), json!("object"));
    let Some(Value::Array(variants)) = schema.get("oneOf") else {
        return;
    };
    let mut fields: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    let mut tags = Vec::new();
    let mut groups: Vec<(Value, Vec<Value>)> = Vec::new();
    for mut variant in variants.clone() {
        let Some(properties) = variant["properties"].as_object_mut() else {
            return;
        };
        let Some(name) = properties.remove(tag).and_then(|v| v.get("const").cloned()) else {
            return;
        };
        tags.push(name.clone());
        for (key, shape) in properties {
            let shapes = fields.entry(key.clone()).or_default();
            if !shapes.contains(shape) {
                shapes.push(shape.clone());
            }
        }
        if let Some((_, names)) = groups.iter_mut().find(|(shape, _)| *shape == variant) {
            names.push(name);
        } else {
            groups.push((variant, vec![name]));
        }
    }

    // A field may be optional in one action and required in another.
    let mut properties = Map::new();
    properties.insert(tag.into(), json!({"type":"string","enum":tags}));
    let mut required = vec![tag.to_owned()];
    for (key, shapes) in fields {
        let common = groups.iter().all(|(variant, _)| {
            variant["required"]
                .as_array()
                .is_some_and(|keys| keys.contains(&json!(key)))
        });
        if common {
            required.push(key.clone());
        }
        let shape = match shapes.as_slice() {
            [only] => only.clone(),
            _ => json!({"anyOf":shapes}),
        };
        properties.insert(key, shape);
    }

    let mut choices = Vec::new();
    for (mut variant, names) in groups {
        // Root validation owns shared fields such as the switcher and
        // rejects unknown keys. For each action, exclude only the fields
        // that belong to other actions and narrow any differing types.
        let Some(branch) = variant.as_object_mut() else {
            return;
        };
        branch.remove("type");
        branch.remove("additionalProperties");
        let Some(fields) = branch.get_mut("properties").and_then(Value::as_object_mut) else {
            return;
        };
        for (key, shape) in &properties {
            if fields.get(key) == Some(shape) {
                fields.remove(key);
            } else if !fields.contains_key(key) {
                fields.insert(key.clone(), Value::Bool(false));
            }
        }
        fields.insert(tag.into(), json!({"enum":names}));
        choices.push(variant);
    }
    schema.remove("oneOf");
    schema.insert("properties".into(), properties.into());
    schema.insert("required".into(), required.into());
    schema.insert("additionalProperties".into(), false.into());
    if choices.len() > 1 {
        schema.insert("dependentSchemas".into(), json!({(tag): {"oneOf":choices}}));
    }
}
