//! The documentation of a server, made from its answers and types:
//! `/openapi.json` for other tools, and `/docs` for people.

use marteko::json::Json;

use crate::{Kind, login, Route, Schema, Server, Source, TypeInfo, rules};

/// Reads `/openapi.json` and shows it.
pub const PAGE: &str = include_str!("docs.html");

/// An object, with the comment as its description if there is one.
fn described(mut fields: Vec<(&str, Json)>, about: &str) -> Json {
    if !about.is_empty() {
        fields.push(("description", about.into()));
    }
    Json::object(fields)
}

fn content(schema: Json) -> Json {
    Json::object([("application/json", Json::object([("schema", schema)]))])
}

pub fn openapi<S>(server: &Server<S>) -> Json {
    let mut paths: Vec<(String, Json)> = Vec::new();
    for route in &server.routes {
        let method = if route.kind == Kind::Post { "post" } else { "get" };
        let entry = (method.to_string(), operation(route));
        // `load` and `post` on one address are together.
        match paths.iter_mut().find(|(p, _)| p == route.path) {
            Some((_, Json::Object(methods))) => methods.push(entry),
            _ => paths.push((route.path.to_string(), Json::Object(vec![entry]))),
        }
    }
    let error = Json::object([("error", Json::object([("type", Json::from("string"))]))]);
    let problem = Json::object([
        ("type", "object".into()),
        ("required", vec!["error"].into()),
        ("properties", error),
    ]);
    let problem = Json::object([
        ("description", "Something is wrong with the request".into()),
        ("content", content(problem)),
    ]);
    // Only a server that asks who you are has this.
    let cookie = Json::object([
        ("type", "apiKey".into()),
        ("in", "cookie".into()),
        ("name", login::cookie_name(server.name).into()),
    ]);
    let login = server.routes.iter().any(|r| r.needs.is_some());
    let login = if login { vec![("login", cookie)] } else { Vec::new() };
    let types = server
        .types
        .iter()
        .map(|t| (t.name.to_string(), type_schema(t)))
        .collect();
    let info = vec![("title", server.name.into()), ("version", "1".into())];
    Json::object([
        ("openapi", "3.1.0".into()),
        ("info", described(info, server.about)),
        ("paths", Json::Object(paths)),
        (
            "components",
            Json::object([
                ("schemas", Json::Object(types)),
                ("responses", Json::object([("Problem", problem)])),
                ("securitySchemes", Json::object(login)),
            ]),
        ),
    ])
}

fn operation<S>(route: &Route<S>) -> Json {
    let mut fields = Vec::new();
    // The first line of the comment is the title.
    if let Some(first) = route.about.lines().next() {
        fields.push(("summary", Json::from(first)));
    }
    let parameters: Vec<Json> = route
        .inputs
        .iter()
        .filter(|i| i.from != Source::Body)
        .map(|i| {
            let path = i.from == Source::Path;
            Json::object([
                ("name", i.name.into()),
                ("in", if path { "path" } else { "query" }.into()),
                ("required", true.into()),
                ("schema", schema(&i.schema)),
            ])
        })
        .collect();
    if !parameters.is_empty() {
        fields.push(("parameters", Json::Array(parameters)));
    }
    if let Some(body) = route.inputs.iter().find(|i| i.from == Source::Body) {
        let body = Json::object([
            ("required", true.into()),
            ("content", content(schema(&body.schema))),
        ]);
        fields.push(("requestBody", body));
    }
    let mut responses = vec![match &route.returns {
        Some(t) if route.kind == Kind::Listen => {
            let sent = Json::object([("schema", schema(t))]);
            let sent = Json::object([("text/event-stream", sent)]);
            let about = "The connection stays open; every event has this in its data";
            ("200", described(vec![("content", sent)], about))
        }
        Some(t) => (
            "200",
            described(vec![("content", content(schema(t)))], "It worked"),
        ),
        None => ("204", described(Vec::new(), "It worked; nothing comes back")),
    }];
    let problem = || Json::object([("$ref", Json::from("#/components/responses/Problem"))]);
    if route.can_fail || !route.inputs.is_empty() {
        responses.push(("400", problem()));
    }
    if let Some(limit) = &route.at_most {
        responses.push(("429", problem()));
        fields.push(("x-marteko-at-most", limit.show().into()));
    }
    if route.needs.is_some() {
        responses.extend([("401", problem()), ("403", problem())]);
        let login = Json::object([("login", Json::Array(Vec::new()))]);
        fields.push(("security", Json::Array(vec![login])));
    }
    fields.push(("responses", Json::object(responses)));
    described(fields, route.about)
}

fn type_schema(t: &TypeInfo) -> Json {
    let needed: Vec<&str> = t
        .fields
        .iter()
        .filter(|f| !f.optional)
        .map(|f| f.name)
        .collect();
    let properties = t
        .fields
        .iter()
        .map(|f| {
            let mut json = schema(&f.schema);
            if let Json::Object(fields) = &mut json {
                rules::describe(&f.rules, matches!(f.schema, Schema::List(_)), fields);
            }
            if f.optional {
                // Also `null`: that is how a missing value is sent back.
                let null = Json::object([("type", Json::from("null"))]);
                json = Json::object([("anyOf", Json::Array(vec![json, null]))]);
            }
            if let Json::Object(fields) = &mut json
                && !f.about.is_empty()
            {
                fields.push(("description".into(), f.about.into()));
            }
            (f.name.to_string(), json)
        })
        .collect();
    described(
        vec![
            ("type", "object".into()),
            ("required", needed.into()),
            ("properties", Json::Object(properties)),
        ],
        t.about,
    )
}

/// A Marteko type as JSON Schema. `x-marteko` is how it is written in Marteko.
fn schema(s: &Schema) -> Json {
    let mut fields: Vec<(&str, Json)> = match s {
        Schema::Number => vec![("type", "integer".into())],
        Schema::Id => vec![("type", "integer".into()), ("minimum", 0.into())],
        Schema::Decimal => vec![("type", "number".into())],
        Schema::Text => vec![("type", "string".into())],
        Schema::Boolean => vec![("type", "boolean".into())],
        Schema::List(item) => vec![("type", "array".into()), ("items", schema(item))],
        Schema::Type(name) => vec![("$ref", format!("#/components/schemas/{name}").into())],
    };
    fields.push(("x-marteko", s.show().into()));
    Json::object(fields)
}
