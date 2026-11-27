use serde_json::{Map, Value};

const MAX_ERRORS: usize = 8;

pub const MAX_SAFE_INTEGER: f64 = 9007199254740991.0;

#[derive(Debug, Clone)]
pub enum TypeBox {
    SchemaFalse,
    String { pattern: Option<String>, min_length: Option<f64> },
    /// Type.Number({minimum?, maximum?, exclusiveMinimum?}).
    Number {
        minimum: Option<f64>,
        maximum: Option<f64>,
        exclusive_minimum: Option<f64>,
    },
    /// Type.Integer({minimum?, maximum?, exclusiveMinimum?}) — type: 'integer'.
    Integer {
        minimum: Option<f64>,
        maximum: Option<f64>,
        exclusive_minimum: Option<f64>,
    },
    /// Type.Boolean({...}).
    Boolean,
    /// Type.Literal(v) — {type: LiteralTypeName(v), const: v}.
    Literal { type_name: &'static str, const_value: Value },
    Enum { values: Vec<Value> },
    /// Type.Union([...], options) — {anyOf: [...]}.
    Union { any_of: Vec<TypeBox> },
    /// Type.Array(item, {maxItems?}) — {type:'array', items}.
    Array { items: Box<TypeBox>, max_items: Option<f64> },
    Unknown,
    /// Type.Null() = {type: 'null'} (null.mjs).
    Null,
    Object {
        properties: Vec<(String, TypeBox)>,
        optional: Vec<bool>,
        required: Vec<String>,
    },
    ObjectAdditional {
        properties: Vec<(String, TypeBox)>,
        optional: Vec<bool>,
        required: Vec<String>,
        additional: AdditionalProperties,
    },
    /// Type.Record(Type.String(), V, options) — {type:'object',
    /// patternProperties:{'^.*$': V}} (from_key_string.mjs + record_create.mjs).
    Record { value: Box<TypeBox> },
}

#[derive(Debug, Clone)]
pub enum AdditionalProperties {
    True,
    False,
    Schema(Box<TypeBox>),
}

pub fn type_object(properties: Vec<(&str, bool, TypeBox)>) -> TypeBox {
    object_common(properties, None)
}

pub fn type_object_additional(
    properties: Vec<(&str, bool, TypeBox)>,
    additional: AdditionalProperties,
) -> TypeBox {
    object_common(properties, Some(additional))
}

fn object_common(properties: Vec<(&str, bool, TypeBox)>, additional: Option<AdditionalProperties>) -> TypeBox {
    let props: Vec<(String, TypeBox)> = properties
        .iter()
        .map(|(k, _, s)| ((*k).to_string(), s.clone()))
        .collect();
    let optional: Vec<bool> = properties.iter().map(|(_, o, _)| *o).collect();
    let required: Vec<String> = properties
        .iter()
        .filter(|(_, o, _)| !*o)
        .map(|(k, _, _)| (*k).to_string())
        .collect();
    match additional {
        Some(add) => TypeBox::ObjectAdditional { properties: props, optional, required, additional: add },
        None => TypeBox::Object { properties: props, optional, required },
    }
}

fn literal_type_name(value: &Value) -> &'static str {
    match value {
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        _ => "unknown",
    }
}

/// `Type.Literal(value)`.
pub fn type_literal(value: Value) -> TypeBox {
    let type_name = literal_type_name(&value);
    TypeBox::Literal { type_name, const_value: value }
}

pub fn type_string() -> TypeBox {
    TypeBox::String { pattern: None, min_length: None }
}

/// `Type.String({pattern})` — keyword pattern (keybindings key-id schema).
pub fn type_string_pattern(pattern: impl Into<String>) -> TypeBox {
    TypeBox::String { pattern: Some(pattern.into()), min_length: None }
}

pub fn type_string_min_length(min_length: f64) -> TypeBox {
    TypeBox::String { pattern: None, min_length: Some(min_length) }
}

pub fn type_number_exclusive_minimum(exclusive_minimum: f64) -> TypeBox {
    TypeBox::Number { minimum: None, maximum: None, exclusive_minimum: Some(exclusive_minimum) }
}

pub fn type_array_max_items(items: TypeBox, max_items: f64) -> TypeBox {
    TypeBox::Array { items: Box::new(items), max_items: Some(max_items) }
}

pub fn type_unknown() -> TypeBox {
    TypeBox::Unknown
}

/// `Type.Null()` — {type: 'null'}.
pub fn type_null() -> TypeBox {
    TypeBox::Null
}

// ─────────────────────────────────────────────────────────────────────────
// Error object (error/errors.mjs + schema/errors.mjs + locale en_US)
// ─────────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone)]
pub struct ValidationError {
    pub keyword: &'static str,
    pub schema_path: String,
    pub instance_path: String,
    pub params: Value,
}

impl ValidationError {
    pub fn to_localized(&self) -> Value {
        Value::Object({
            let mut m = Map::new();
            m.insert("keyword".into(), Value::String(self.keyword.into()));
            m.insert("schemaPath".into(), Value::String(self.schema_path.clone()));
            m.insert("instancePath".into(), Value::String(self.instance_path.clone()));
            m.insert("params".into(), self.params.clone());
            m.insert("message".into(), Value::String(self.localized_message()));
            m
        })
    }

    pub fn localized_message(&self) -> String {
        match self.keyword {
            "additionalProperties" => "must not have additional properties".into(),
            "anyOf" => "must match a schema in anyOf".into(),
            "boolean" => "schema is false".into(),
            "const" => "must be equal to constant".into(),
            "enum" => "must be equal to one of the allowed values".into(),
            "maxItems" => format!("must not have more than {} items", limit_of(&self.params)),
            "maximum" => format!("must be {} {}", cmp_of(&self.params), limit_of(&self.params)),
            "minLength" => format!("must not have fewer than {} characters", limit_of(&self.params)),
            "minimum" => format!("must be {} {}", cmp_of(&self.params), limit_of(&self.params)),
            "exclusiveMinimum" => format!("must be {} {}", cmp_of(&self.params), limit_of(&self.params)),
            "pattern" => {
                format!("must match pattern \"{}\"", self.params.get("pattern").and_then(Value::as_str).unwrap_or(""))
            }
            "required" => {
                let props = self
                    .params
                    .get("requiredProperties")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let joined: Vec<String> = props.iter().map(|p| js_string(p)).collect();
                format!("must have required properties {}", joined.join(", "))
            }
            "type" => match self.params.get("type") {
                Some(Value::String(t)) => format!("must be {t}"),
                Some(Value::Array(ts)) => {
                    let joined: Vec<String> = ts.iter().map(js_string).collect();
                    format!("must be either {}", joined.join(" or "))
                }
                _ => "must be either ".into(),
            },
            _ => "an unknown validation error occurred".into(),
        }
    }
}

fn cmp_of(params: &Value) -> String {
    params.get("comparison").and_then(Value::as_str).unwrap_or("").to_string()
}

fn limit_of(params: &Value) -> String {
    match params.get("limit") {
        Some(Value::Number(n)) => num_param_text(n),
        _ => String::new(),
    }
}

fn num_param_text(n: &serde_json::Number) -> String {
    if let Some(i) = n.as_i64() {
        return i.to_string();
    }
    if let Some(u) = n.as_u64() {
        return u.to_string();
    }
    match n.as_f64() {
        Some(f) if f.is_finite() && f.fract() == 0.0 && f.abs() <= 9.007_199_254_740_992e15 => {
            format!("{}", f as i64)
        }
        Some(f) => js_semantics::js_number_to_string(f),
        None => "null".into(),
    }
}

fn js_string(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

fn num_param(f: f64) -> Value {
    if f.is_finite() && f.fract() == 0.0 && f.abs() <= 9.007_199_254_740_992e15 {
        Value::from(f as i64)
    } else {
        Value::from(f)
    }
}

fn js_strict_eq(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => match (x.as_f64(), y.as_f64()) {
            (Some(x), Some(y)) => x == y,
            _ => false,
        },
        (Value::Null, Value::Null) => true,
        (Value::Bool(x), Value::Bool(y)) => x == y,
        (Value::String(x), Value::String(y)) => x == y,
        _ => false,
    }
}

#[derive(Default)]
struct ErrorContext {
    errors: Vec<ValidationError>,
}

impl ErrorContext {
    fn at_capacity(&self) -> bool {
        self.errors.len() >= MAX_ERRORS
    }
    fn add_error(&mut self, error: ValidationError) -> bool {
        if !self.at_capacity() {
            self.errors.push(error);
        }
        false
    }
}

// ─────────────────────────────────────────────────────────────────────────
// Check (CheckSchema — short-circuit)
// ─────────────────────────────────────────────────────────────────────────

/// `Guard.IsInteger` = Number.isInteger.
fn is_integer_value(v: &Value) -> bool {
    match v {
        Value::Number(n) => match n.as_f64() {
            Some(f) => f.is_finite() && f.fract() == 0.0,
            None => false,
        },
        _ => false,
    }
}

fn check_type_name(type_name: &str, value: &Value) -> bool {
    match type_name {
        "object" => value.is_object(), // IsObjectNotArray: serde object ≠ array
        "array" => value.is_array(),
        "boolean" => value.is_boolean(),
        "integer" => is_integer_value(value),
        "number" => value.is_number(),
        "null" => value.is_null(),
        "string" => value.is_string(),
        _ => true,
    }
}

fn check_number_keywords(schema: &TypeBox, value: f64) -> bool {
    let (minimum, maximum, exclusive_minimum) = match schema {
        TypeBox::Number { minimum, maximum, exclusive_minimum }
        | TypeBox::Integer { minimum, maximum, exclusive_minimum } => (*minimum, *maximum, *exclusive_minimum),
        _ => (None, None, None),
    };
    if let Some(xmin) = exclusive_minimum {
        if !(value > xmin) {
            return false;
        }
    }
    if let Some(max) = maximum {
        if !(value <= max) {
            return false;
        }
    }
    if let Some(min) = minimum {
        if !(value >= min) {
            return false;
        }
    }
    true
}

fn is_regional_indicator(point: u32) -> bool {
    (0x1F1E6..=0x1F1FF).contains(&point)
}

fn is_variation_selector(point: u32) -> bool {
    (0xFE00..=0xFE0F).contains(&point)
}

fn is_combining_mark(point: u32) -> bool {
    (0x0300..=0x036F).contains(&point)
        || (0x1AB0..=0x1AFF).contains(&point)
        || (0x1DC0..=0x1DFF).contains(&point)
        || (0xFE20..=0xFE2F).contains(&point)
}

fn is_zero_width_joiner(point: u32) -> bool {
    point == 0x200D
}

fn is_high_surrogate(unit: u16) -> bool {
    (0xD800..=0xDBFF).contains(&unit)
}

fn code_point_at(units: &[u16], index: usize) -> (u32, usize) {
    let c = units[index] as u32;
    if is_high_surrogate(units[index]) {
        if let Some(&next) = units.get(index + 1) {
            if (0xDC00..=0xDFFF).contains(&(next as u32)) {
                let point = 0x10000 + ((c - 0xD800) << 10) + (next as u32 - 0xDC00);
                return (point, 2);
            }
        }
    }
    (c, 1)
}

fn is_grapheme_code_point(unit: u16) -> bool {
    unit >= 0x0300
        && (is_high_surrogate(unit)
            || is_combining_mark(unit as u32)
            || is_variation_selector(unit as u32)
            || unit == 0x200D)
}

fn consume_modifiers(units: &[u16], mut index: usize) -> usize {
    while index < units.len() {
        let (point, len) = code_point_at(units, index);
        if is_combining_mark(point) || is_variation_selector(point) {
            index += len;
        } else {
            break;
        }
    }
    index
}

fn next_grapheme_cluster_index(units: &[u16], cluster_start: usize) -> usize {
    let (start_cp, start_len) = code_point_at(units, cluster_start);
    let mut cluster_end = cluster_start + start_len;
    cluster_end = consume_modifiers(units, cluster_end);
    // multi-ZWJ sequences
    while (cluster_end as i64) < units.len() as i64 - 1 {
        let (cp, _) = code_point_at(units, cluster_end);
        if !is_zero_width_joiner(cp) {
            break;
        }
        let (_next_cp, next_len) = code_point_at(units, cluster_end + 1);
        cluster_end += 1 + next_len;
        cluster_end = consume_modifiers(units, cluster_end);
    }
    // regional indicator pairs (flags)
    if is_regional_indicator(start_cp) && cluster_end < units.len() {
        let (cp2, len2) = code_point_at(units, cluster_end);
        if is_regional_indicator(cp2) {
            cluster_end += len2;
        }
    }
    cluster_end
}

fn is_min_length_segmented(units: &[u16], min_length: f64) -> bool {
    let mut count = 0.0f64;
    let mut index = 0usize;
    while index < units.len() {
        index = next_grapheme_cluster_index(units, index);
        count += 1.0;
        if count >= min_length {
            return true;
        }
    }
    false
}

fn check_min_length(min_length: f64, s: &str) -> bool {
    let units = js_semantics::utf16_units(s);
    if min_length == 0.0 {
        return true;
    }
    if (units.len() as f64) < min_length {
        return false;
    }
    let mut index = 0usize;
    loop {
        if is_grapheme_code_point(units[index]) {
            return is_min_length_segmented(&units, min_length);
        }
        index += 1;
        if index as f64 >= min_length {
            return true;
        }
    }
}

fn check_pattern(pattern: &str, value: &str) -> bool {
    match pi_tui::jsregex::Pattern::compile(pattern, "u") {
        Ok(re) => re.test(&js_semantics::utf16_units(value)),
        Err(_) => false,
    }
}

fn check_const(const_value: &Value, value: &Value) -> bool {
    js_strict_eq(value, const_value)
}

fn check_enum(values: &[Value], value: &Value) -> bool {
    values.iter().any(|option| js_strict_eq(value, option))
}

fn check_properties(schema: &TypeBox, value: &Map<String, Value>) -> bool {
    let properties = match schema {
        TypeBox::Object { properties, .. } | TypeBox::ObjectAdditional { properties, .. } => properties,
        _ => return true,
    };
    properties.iter().all(|(key, prop_schema)| match value.get(key) {
        None => true, // !HasPropertyKey
        Some(v) => check_schema(prop_schema, v),
    })
}

fn check_additional_properties(schema: &TypeBox, value: &Map<String, Value>) -> bool {
    let (additional, properties) = match schema {
        TypeBox::ObjectAdditional { properties, additional, .. } => (additional, properties),
        _ => return true,
    };
    match additional {
        AdditionalProperties::True => true, // IsAdditionalPropertiesIgnored
        AdditionalProperties::False => {
            value.keys().all(|key| properties.iter().any(|(name, _)| name == key))
        }
        AdditionalProperties::Schema(prop_schema) => value.iter().all(|(key, v)| {
            if properties.iter().any(|(name, _)| name == key) {
                true
            } else {
                check_schema(prop_schema, v)
            }
        }),
    }
}

fn check_pattern_properties(schema: &TypeBox, value: &Map<String, Value>) -> bool {
    let value_schema = match schema {
        TypeBox::Record { value } => value.as_ref(),
        _ => return true,
    };
    value.values().all(|v| check_schema(value_schema, v))
}

pub fn check_schema(schema: &TypeBox, value: &Value) -> bool {
    if matches!(schema, TypeBox::SchemaFalse) {
        return false;
    }
    // 1. type (IsType → CheckType)
    let type_ok = match schema {
        TypeBox::Object { .. } | TypeBox::ObjectAdditional { .. } | TypeBox::Record { .. } => {
            check_type_name("object", value)
        }
        TypeBox::Array { .. } => check_type_name("array", value),
        TypeBox::String { .. } => check_type_name("string", value),
        TypeBox::Number { .. } => check_type_name("number", value),
        TypeBox::Integer { .. } => check_type_name("integer", value),
        TypeBox::Boolean => check_type_name("boolean", value),
        TypeBox::Literal { type_name, .. } => check_type_name(type_name, value),
        TypeBox::Null => check_type_name("null", value),
        TypeBox::Union { .. } | TypeBox::Enum { .. } | TypeBox::Unknown | TypeBox::SchemaFalse => true,
    };
    if !type_ok {
        return false;
    }

    if value.is_object() {
        let obj = value.as_object().expect("is_object");
        match schema {
            TypeBox::Object { required, .. } | TypeBox::ObjectAdditional { required, .. } => {
                if !required.iter().all(|key| obj.contains_key(key)) {
                    return false;
                }
            }
            _ => {}
        }
        if !check_additional_properties(schema, obj) {
            return false;
        }
        if !check_pattern_properties(schema, obj) {
            return false;
        }
        if !check_properties(schema, obj) {
            return false;
        }
    }

    if let (Value::Array(items), TypeBox::Array { items: item_schema, max_items }) = (value, schema) {
        if !items.iter().all(|element| check_schema(item_schema, element)) {
            return false;
        }
        if let Some(max) = max_items {
            if !((items.len() as f64) <= *max) {
                return false;
            }
        }
    }

    if let (Value::String(s), TypeBox::String { pattern, min_length }) = (value, schema) {
        if let Some(ml) = min_length {
            if !check_min_length(*ml, s) {
                return false;
            }
        }
        if let Some(p) = pattern {
            if !check_pattern(p, s) {
                return false;
            }
        }
    }

    if let Value::Number(n) = value {
        if let Some(f) = n.as_f64() {
            if !check_number_keywords(schema, f) {
                return false;
            }
        }
    }

    match schema {
        TypeBox::Literal { const_value, .. } => {
            if !check_const(const_value, value) {
                return false;
            }
        }
        TypeBox::Enum { values } => {
            if !check_enum(values, value) {
                return false;
            }
        }
        TypeBox::Union { any_of } => {
            if !any_of.iter().any(|member| check_schema(member, value)) {
                return false;
            }
        }
        _ => {}
    }
    true
}

/// `Value.Check` — entry stateless.
pub fn check(schema: &TypeBox, value: &Value) -> bool {
    check_schema(schema, value)
}

fn add_type_error(ctx: &mut ErrorContext, schema_path: &str, instance_path: &str, type_param: Value) -> bool {
    ctx.add_error(ValidationError {
        keyword: "type",
        schema_path: schema_path.to_string(),
        instance_path: instance_path.to_string(),
        params: Value::Object({
            let mut m = Map::new();
            m.insert("type".into(), type_param);
            m
        }),
    })
}

fn error_required(ctx: &mut ErrorContext, schema_path: &str, instance_path: &str, required: &[String], value: &Map<String, Value>) -> bool {
    let missing: Vec<Value> = required
        .iter()
        .filter(|key| !value.contains_key(*key))
        .map(|key| Value::String(key.clone()))
        .collect();
    if missing.is_empty() {
        return true;
    }
    ctx.add_error(ValidationError {
        keyword: "required",
        schema_path: schema_path.to_string(),
        instance_path: instance_path.to_string(),
        params: Value::Object({
            let mut m = Map::new();
            m.insert("requiredProperties".into(), Value::Array(missing));
            m
        }),
    })
}

fn error_additional_properties(ctx: &mut ErrorContext, schema_path: &str, instance_path: &str, schema: &TypeBox, value: &Map<String, Value>) -> bool {
    let (additional, properties) = match schema {
        TypeBox::ObjectAdditional { properties, additional, .. } => (additional, properties),
        _ => return true,
    };
    let is_known = |key: &str| properties.iter().any(|(name, _)| name == key);
    let mut extra: Vec<Value> = Vec::new();
    let mut ok = true;
    for (key, v) in value {
        if is_known(key) {
            continue;
        }
        match additional {
            AdditionalProperties::True => continue, // IsAdditionalPropertiesIgnored
            AdditionalProperties::False => {
                let next_instance_path = format!("{instance_path}/{key}");
                let next_schema_path = format!("{schema_path}/additionalProperties");
                if !error_schema(ctx, &next_schema_path, &next_instance_path, &TypeBox::SchemaFalse, v) {
                    ok = false;
                }
                extra.push(Value::String(key.clone()));
            }
            AdditionalProperties::Schema(prop_schema) => {
                let next_instance_path = format!("{instance_path}/{key}");
                let next_schema_path = format!("{schema_path}/additionalProperties");
                if !error_schema(ctx, &next_schema_path, &next_instance_path, prop_schema, v) {
                    ok = false;
                    extra.push(Value::String(key.clone()));
                }
            }
        }
    }
    if ok && extra.is_empty() {
        return true;
    }
    ctx.add_error(ValidationError {
        keyword: "additionalProperties",
        schema_path: schema_path.to_string(),
        instance_path: instance_path.to_string(),
        params: Value::Object({
            let mut m = Map::new();
            m.insert("additionalProperties".into(), Value::Array(extra));
            m
        }),
    })
}

fn error_properties(ctx: &mut ErrorContext, schema_path: &str, instance_path: &str, schema: &TypeBox, value: &Map<String, Value>) -> bool {
    let (properties, optional) = match schema {
        TypeBox::Object { properties, optional, .. } | TypeBox::ObjectAdditional { properties, optional, .. } => {
            (properties, optional)
        }
        _ => return true,
    };
    let mut ok = true;
    for (index, (key, prop_schema)) in properties.iter().enumerate() {
        let next_schema_path = format!("{schema_path}/properties/{key}");
        let next_instance_path = format!("{instance_path}/{key}");
        let is_property = match value.get(key) {
            None => true,
            Some(v) => error_schema(ctx, &next_schema_path, &next_instance_path, prop_schema, v),
        };
        let _ = optional[index];
        if !is_property {
            ok = false;
        }
    }
    ok
}

fn error_pattern_properties(ctx: &mut ErrorContext, schema_path: &str, instance_path: &str, schema: &TypeBox, value: &Map<String, Value>) -> bool {
    let value_schema = match schema {
        TypeBox::Record { value } => value.as_ref(),
        _ => return true,
    };
    let next_schema_path = format!("{schema_path}/patternProperties/^.*$");
    let mut ok = true;
    for (key, v) in value {
        let next_instance_path = format!("{instance_path}/{key}");
        if !error_schema(ctx, &next_schema_path, &next_instance_path, value_schema, v) {
            ok = false;
        }
    }
    ok
}

fn error_items(ctx: &mut ErrorContext, schema_path: &str, instance_path: &str, item_schema: &TypeBox, value: &[Value]) -> bool {
    let next_schema_path = format!("{schema_path}/items");
    let mut ok = true;
    for (index, element) in value.iter().enumerate() {
        let next_instance_path = format!("{instance_path}/{index}");
        if !error_schema(ctx, &next_schema_path, &next_instance_path, item_schema, element) {
            ok = false;
        }
    }
    ok
}

fn error_any_of(ctx: &mut ErrorContext, schema_path: &str, instance_path: &str, members: &[TypeBox], value: &Value) -> bool {
    let mut failed: Vec<Vec<ValidationError>> = Vec::new();
    let mut passed = false;
    for (index, member) in members.iter().enumerate() {
        let mut next_ctx = ErrorContext::default();
        let next_schema_path = format!("{schema_path}/anyOf/{index}");
        let ok = error_schema(&mut next_ctx, &next_schema_path, instance_path, member, value);
        if ok {
            passed = true;
        } else {
            failed.push(next_ctx.errors);
        }
    }
    if passed {
        return true;
    }
    for errors in failed {
        for error in errors {
            ctx.add_error(error);
        }
    }
    ctx.add_error(ValidationError {
        keyword: "anyOf",
        schema_path: schema_path.to_string(),
        instance_path: instance_path.to_string(),
        params: Value::Object(Map::new()),
    })
}

fn error_schema(ctx: &mut ErrorContext, schema_path: &str, instance_path: &str, schema: &TypeBox, value: &Value) -> bool {
    if ctx.at_capacity() {
        return false;
    }
    if matches!(schema, TypeBox::SchemaFalse) {
        return ctx.add_error(ValidationError {
            keyword: "boolean",
            schema_path: schema_path.to_string(),
            instance_path: instance_path.to_string(),
            params: Value::Object(Map::new()),
        });
    }
    let mut ok = true;

    // 1. type.
    let type_ok = match schema {
        TypeBox::Object { .. } | TypeBox::ObjectAdditional { .. } | TypeBox::Record { .. } => {
            check_type_name("object", value)
        }
        TypeBox::Array { .. } => check_type_name("array", value),
        TypeBox::String { .. } => check_type_name("string", value),
        TypeBox::Number { .. } => check_type_name("number", value),
        TypeBox::Integer { .. } => check_type_name("integer", value),
        TypeBox::Boolean => check_type_name("boolean", value),
        TypeBox::Literal { type_name, .. } => check_type_name(type_name, value),
        TypeBox::Null => check_type_name("null", value),
        TypeBox::Union { .. } | TypeBox::Enum { .. } | TypeBox::Unknown => true,
        TypeBox::SchemaFalse => true,
    };
    if !type_ok {
        let type_param = match schema {
            TypeBox::Literal { type_name, .. } => Value::String((*type_name).into()),
            TypeBox::Union { .. } | TypeBox::Enum { .. } | TypeBox::Unknown => Value::Null,
            _ => Value::String(
                match schema {
                    TypeBox::Object { .. } | TypeBox::ObjectAdditional { .. } | TypeBox::Record { .. } => "object",
                    TypeBox::Array { .. } => "array",
                    TypeBox::String { .. } => "string",
                    TypeBox::Number { .. } => "number",
                    TypeBox::Integer { .. } => "integer",
                    TypeBox::Boolean => "boolean",
                    TypeBox::Null => "null",
                    _ => unreachable!("type_ok is true for this variant"),
                }
                .into(),
            ),
        };
        if !type_param.is_null() {
            ok = add_type_error(ctx, schema_path, instance_path, type_param) && ok;
        }
    }

    if value.is_object() {
        let obj = value.as_object().expect("is_object");
        match schema {
            TypeBox::Object { required, .. } | TypeBox::ObjectAdditional { required, .. } => {
                if !error_required(ctx, schema_path, instance_path, required, obj) {
                    ok = false;
                }
            }
            _ => {}
        }
        if !error_additional_properties(ctx, schema_path, instance_path, schema, obj) {
            ok = false;
        }
        if !error_pattern_properties(ctx, schema_path, instance_path, schema, obj) {
            ok = false;
        }
        if !error_properties(ctx, schema_path, instance_path, schema, obj) {
            ok = false;
        }
    }
    if let (Value::Array(items), TypeBox::Array { items: item_schema, max_items }) = (value, schema) {
        if !error_items(ctx, schema_path, instance_path, item_schema, items) {
            ok = false;
        }
        if let Some(max) = max_items {
            if !((items.len() as f64) <= *max) {
                ok = ctx
                    .add_error(ValidationError {
                        keyword: "maxItems",
                        schema_path: schema_path.to_string(),
                        instance_path: instance_path.to_string(),
                        params: Value::Object({
                            let mut m = Map::new();
                            m.insert("limit".into(), num_param(*max));
                            m
                        }),
                    })
                    && ok;
            }
        }
    }
    if let (Value::String(s), TypeBox::String { pattern, min_length }) = (value, schema) {
        if let Some(ml) = min_length {
            if !check_min_length(*ml, s) {
                ok = ctx
                    .add_error(ValidationError {
                        keyword: "minLength",
                        schema_path: schema_path.to_string(),
                        instance_path: instance_path.to_string(),
                        params: Value::Object({
                            let mut m = Map::new();
                            m.insert("limit".into(), num_param(*ml));
                            m
                        }),
                    })
                    && ok;
            }
        }
        if let Some(p) = pattern {
            if !check_pattern(p, s) {
                ok = ctx
                    .add_error(ValidationError {
                        keyword: "pattern",
                        schema_path: schema_path.to_string(),
                        instance_path: instance_path.to_string(),
                        params: Value::Object({
                            let mut m = Map::new();
                            m.insert("pattern".into(), Value::String(p.clone()));
                            m
                        }),
                    })
                    && ok;
            }
        }
    }
    if let Value::Number(n) = value {
        if let Some(f) = n.as_f64() {
            let (minimum, maximum, exclusive_minimum) = match schema {
                TypeBox::Number { minimum, maximum, exclusive_minimum }
                | TypeBox::Integer { minimum, maximum, exclusive_minimum } => (*minimum, *maximum, *exclusive_minimum),
                _ => (None, None, None),
            };
            if let Some(xmin) = exclusive_minimum {
                if !(f > xmin) {
                    ok = ctx
                        .add_error(ValidationError {
                            keyword: "exclusiveMinimum",
                            schema_path: schema_path.to_string(),
                            instance_path: instance_path.to_string(),
                            params: Value::Object({
                                let mut m = Map::new();
                                m.insert("comparison".into(), Value::String(">".into()));
                                m.insert("limit".into(), num_param(xmin));
                                m
                            }),
                        })
                        && ok;
                }
            }
            if let Some(max) = maximum {
                if !(f <= max) {
                    ok = ctx
                        .add_error(ValidationError {
                            keyword: "maximum",
                            schema_path: schema_path.to_string(),
                            instance_path: instance_path.to_string(),
                            params: Value::Object({
                                let mut m = Map::new();
                                m.insert("comparison".into(), Value::String("<=".into()));
                                m.insert("limit".into(), num_param(max));
                                m
                            }),
                        })
                        && ok;
                }
            }
            if let Some(min) = minimum {
                if !(f >= min) {
                    ok = ctx
                        .add_error(ValidationError {
                            keyword: "minimum",
                            schema_path: schema_path.to_string(),
                            instance_path: instance_path.to_string(),
                            params: Value::Object({
                                let mut m = Map::new();
                                m.insert("comparison".into(), Value::String(">=".into()));
                                m.insert("limit".into(), num_param(min));
                                m
                            }),
                        })
                        && ok;
                }
            }
        }
    }

    // 5. const → enum → anyOf.
    match schema {
        TypeBox::Literal { const_value, .. } => {
            if !check_const(const_value, value) {
                ok = ctx
                    .add_error(ValidationError {
                        keyword: "const",
                        schema_path: schema_path.to_string(),
                        instance_path: instance_path.to_string(),
                        params: Value::Object({
                            let mut m = Map::new();
                            m.insert("allowedValue".into(), const_value.clone());
                            m
                        }),
                    })
                    && ok;
            }
        }
        TypeBox::Enum { values } => {
            if !check_enum(values, value) {
                ok = ctx
                    .add_error(ValidationError {
                        keyword: "enum",
                        schema_path: schema_path.to_string(),
                        instance_path: instance_path.to_string(),
                        params: Value::Object({
                            let mut m = Map::new();
                            m.insert("allowedValues".into(), Value::Array(values.clone()));
                            m
                        }),
                    })
                    && ok;
            }
        }
        TypeBox::Union { any_of } => {
            if !error_any_of(ctx, schema_path, instance_path, any_of, value) {
                ok = false;
            }
        }
        _ => {}
    }
    ok
}

pub fn errors(schema: &TypeBox, value: &Value) -> Vec<Value> {
    let mut ctx = ErrorContext::default();
    error_schema(&mut ctx, "#", "", schema, value);
    ctx.errors.iter().map(ValidationError::to_localized).collect()
}

pub fn validate(schema: &TypeBox, value: &Value) -> Value {
    let ok = check(schema, value);
    Value::Object({
        let mut m = Map::new();
        m.insert("ok".into(), Value::Bool(ok));
        m.insert(
            "errors".into(),
            Value::Array(if ok { Vec::new() } else { errors(schema, value) }),
        );
        m
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn v(s: &str) -> Value {
        serde_json::from_str(s).expect("json")
    }

    #[test]
    fn min_length_grapheme() {
        let s = type_string_min_length(1.0);
        assert!(!check(&s, &v(r#""""#)));
        assert!(check(&s, &v(r#""a""#)));
        assert!(check(&s, &v("\"\u{1f600}\"")));
        assert!(check(&s, &v("\"\u{65}\u{301}\"")));
        assert!(check(&s, &v("\"\u{1f1ee}\u{1f1e9}\"")));
        assert!(check(&s, &v("\"\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}\"")));
        let s2 = type_string_min_length(2.0);
        assert!(!check(&s2, &v("\"\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}\"")));
        assert!(check(&s2, &v("\"\u{e9}\u{e9}\"")));
        assert!(!check(&s2, &v("\"\u{2601}\u{fe0f}\u{fe0f}\"")));
        assert!(check(&s2, &v("\"\u{1100}\u{1161}\"")));
        assert!(!check(&s2, &v("\"\u{1f600}\"")));
        let errs = errors(&s2, &v("\"\u{65}\u{301}\""));
        assert_eq!(errs.len(), 1);
        assert_eq!(errs[0]["keyword"], "minLength");
        assert_eq!(errs[0]["message"], "must not have fewer than 2 characters");
        assert_eq!(errs[0]["params"]["limit"], json!(2));
    }

    #[test]
    fn exclusive_minimum() {
        let s = TypeBox::Number { minimum: None, maximum: None, exclusive_minimum: Some(0.0) };
        assert!(!check(&s, &json!(0.0)));
        assert!(check(&s, &json!(0.5)));
        assert!(!check(&s, &json!(-1.0)));
        let errs = errors(&s, &json!(0.0));
        assert_eq!(errs[0]["keyword"], "exclusiveMinimum");
        assert_eq!(errs[0]["message"], "must be > 0");
        assert_eq!(errs[0]["params"]["comparison"], ">");
        assert_eq!(errs[0]["params"]["limit"], json!(0));
        let both = TypeBox::Number {
            minimum: None,
            maximum: Some(10.0),
            exclusive_minimum: Some(0.0),
        };
        let errs = errors(&both, &json!(0.0));
        assert_eq!(errs.len(), 1);
        assert_eq!(errs[0]["keyword"], "exclusiveMinimum");
    }

    #[test]
    fn max_items() {
        let s = type_array_max_items(TypeBox::String { pattern: None, min_length: None }, 3.0);
        assert!(check(&s, &json!(["a", "b", "c"])));
        assert!(!check(&s, &json!(["a", "b", "c", "d"])));
        let errs = errors(&s, &json!(["a", "b", "c", "d"]));
        assert_eq!(errs[0]["keyword"], "maxItems");
        assert_eq!(errs[0]["message"], "must not have more than 3 items");
        assert_eq!(errs[0]["params"]["limit"], json!(3));
        let errs = errors(
            &s,
            &json!(["a", 42, "c", "d", "e"]),
        );
        assert_eq!(errs[0]["keyword"], "type");
        assert_eq!(errs[0]["schemaPath"], "#/items");
        assert_eq!(errs[1]["keyword"], "maxItems");
    }

    // ── Unknown / Null ──────────────────────────────────────────────────────
    #[test]
    fn unknown_and_null() {
        let unknown = type_unknown();
        for value in [
            json!({"a": 1}),
            json!([1, 2]),
            json!("x"),
            json!(0),
            Value::Null,
            json!(false),
        ] {
            assert!(check(&unknown, &value), "{value}");
            assert!(errors(&unknown, &value).is_empty());
        }
        let null_schema = type_null();
        assert!(check(&null_schema, &Value::Null));
        let errs = errors(&null_schema, &json!(42));
        assert_eq!(errs[0]["keyword"], "type");
        assert_eq!(errs[0]["message"], "must be null");
        let union = TypeBox::Union { any_of: vec![type_string(), type_null()] };
        assert!(check(&union, &Value::Null));
        let errs = errors(&union, &json!(42));
        assert_eq!(errs.len(), 3);
        assert_eq!(errs[1]["params"]["type"], "null");
    }
}
