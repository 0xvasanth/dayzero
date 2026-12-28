//! The description of an API: what it says about each route, and that the routes keep to it.
#![cfg(feature = "validator")]

#[path = "support/calls/mod.rs"]
mod calls;

use calls::{JSON, call, connect, request, send};
use dayzero::openapi::{OpenApi, SignIn, api, doc};
use dayzero::prelude::*;
use dayzero::server::routes::{Created, Service};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use validator::Validate;

/// A service with its own types, as if it were a crate of its own.
mod notes {
    use super::*;

    #[derive(Deserialize, JsonSchema, Validate)]
    pub struct Group {
        #[validate(length(max = 5))]
        pub project: String,
    }

    #[derive(Deserialize, JsonSchema, Validate)]
    pub struct Address {
        pub project: String,
        #[validate(range(min = 1))]
        pub id: i64,
    }

    #[derive(Deserialize, JsonSchema, Validate)]
    pub struct New {
        /// Shown in lists.
        #[validate(length(min = 1, max = 10))]
        pub title: String,
        #[validate(email)]
        pub owner: Option<String>,
        #[validate(nested)]
        pub place: Place,
    }

    /// It is read and written, in two shapes: only a request can leave the floor out.
    #[derive(Serialize, Deserialize, JsonSchema, Validate)]
    pub struct Place {
        #[validate(length(max = 3))]
        pub city: String,
        #[serde(default)]
        pub floor: u32,
    }

    #[derive(Serialize, JsonSchema)]
    pub struct Note {
        pub id: i64,
        pub title: String,
        pub place: Place,
    }

    #[derive(Deserialize, JsonSchema, Validate)]
    pub struct Search {
        #[validate(length(min = 3))]
        pub text: Option<String>,
        #[validate(range(max = 50))]
        pub size: u32,
    }

    async fn create(
        ValidPath(_): ValidPath<Group>,
        ValidJson(new): ValidJson<New>,
    ) -> Result<Created<Json<Note>>> {
        let New { title, place, .. } = new;
        Ok(Created(Json(Note {
            id: 1,
            title,
            place,
        })))
    }

    async fn show(ValidPath(at): ValidPath<Address>) -> Result<Json<Note>> {
        match at.id {
            1 => Ok(Json(Note {
                id: 1,
                title: at.project,
                place: Place {
                    city: "Rom".into(),
                    floor: 0,
                },
            })),
            _ => Err(Error::not_found("note")),
        }
    }

    async fn list(
        ValidPath(_): ValidPath<Group>,
        ValidQuery(search): ValidQuery<Search>,
    ) -> Json<Page<String>> {
        let params = PageParams::<100, 20>::new(1, search.size);
        Json(Page::numbered(
            search.text.into_iter().collect(),
            &params,
            1,
        ))
    }

    async fn all(ValidQuery(params): ValidQuery<CursorParams<i64, 30, 10>>) -> Json<u64> {
        Json(params.fetch_limit())
    }

    async fn send(_: Upload) {}

    pub fn routes() -> Routes {
        Routes::new("/notes")
            .get("/", doc(list), Access::SignedIn)
            .post("/", doc(create).summary("Write a note"), Access::Public)
            .get("/{id}", doc(show), Access::Public)
            .get("/all", doc(all), Access::Public)
            .put(
                "/file",
                doc(send).file("text"),
                Access::needs("notes:write"),
            )
            .tag("notes")
    }
}

mod files {
    use super::*;

    /// The name of a type of the other service.
    #[derive(Deserialize, JsonSchema, Validate)]
    pub struct New {
        pub path: String,
    }

    async fn create(ValidJson(new): ValidJson<New>) -> String {
        new.path
    }

    pub fn routes() -> Routes {
        Routes::new("/files").post("/{*rest}", doc(create), Access::Public)
    }
}

fn routes() -> Routes {
    let project = Routes::new("/projects/{project}").nest(notes::routes());
    Routes::new("/v1").nest(project.nest(files::routes()))
}

const NOTES: &str = "/v1/projects/{project}/notes";

fn file() -> Value {
    routes().openapi(&OpenApi::new("Notes", "1.2.3"))
}

/// The part of the file that `place` links to, or the part itself.
fn follow<'a>(file: &'a Value, place: &'a Value) -> &'a Value {
    let to = place["$ref"].as_str();
    to.map_or(place, |to| file.pointer(&to[1..]).unwrap())
}

fn agrees(file: &Value, schema: &Value, value: &Value) -> bool {
    let mut schema = schema.clone();
    schema["components"] = file["components"].clone();
    let options = jsonschema::options().should_validate_formats(true);
    options.build(&schema).unwrap().is_valid(value)
}

#[test]
fn each_route_says_where_it_is_and_who_may_call_it() {
    let file = file();
    assert_eq!(file["openapi"], "3.1.0");
    assert_eq!(
        file["info"],
        json!({ "title": "Notes", "version": "1.2.3" })
    );
    let paths: Vec<_> = file["paths"].as_object().unwrap().keys().collect();
    assert_eq!(
        paths,
        [
            "/v1/projects/{project}/files/{rest}",
            NOTES,
            "/v1/projects/{project}/notes/all",
            "/v1/projects/{project}/notes/file",
            "/v1/projects/{project}/notes/{id}",
        ]
    );
    let notes = &file["paths"][NOTES];
    assert_eq!(notes["get"]["security"], json!([{ "bearer": [] }]));
    assert_eq!(notes["post"].get("security"), None);
    assert_eq!(notes["post"]["summary"], "Write a note");
    assert_eq!(notes["post"]["tags"], json!(["notes"]));
    let upload = &file["paths"]["/v1/projects/{project}/notes/file"]["put"];
    assert_eq!(upload["security"], json!([{ "bearer": ["notes:write"] }]));
    let form = &upload["requestBody"]["content"]["multipart/form-data"]["schema"];
    assert_eq!(form["required"], json!(["text"]));

    let statuses = |operation: &Value| -> Vec<String> {
        let answers = operation["responses"].as_object().unwrap();
        answers.keys().cloned().collect()
    };
    assert_eq!(statuses(&notes["post"]), ["201", "422", "default"]);
    assert_eq!(statuses(&notes["get"]), ["200", "401", "422", "default"]);
    let all = ["200", "401", "403", "422", "default"];
    assert_eq!(statuses(upload), all);
}

#[test]
fn parameters_of_every_group_carry_their_rules() {
    let file = file();
    let parameters = &file["paths"]["/v1/projects/{project}/notes/{id}"]["get"]["parameters"];
    let id = json!({ "type": "integer", "format": "int64", "minimum": 1 });
    assert_eq!(
        *parameters,
        json!([
            { "name": "project", "in": "path", "required": true, "schema": { "type": "string" } },
            { "name": "id", "in": "path", "required": true, "schema": id },
        ])
    );
    let query = &file["paths"][NOTES]["get"]["parameters"];
    let text = query
        .as_array()
        .unwrap()
        .iter()
        .find(|one| one["name"] == "text");
    // Not `null`, which an address cannot say.
    let schema = json!({ "type": "string", "minLength": 3 });
    let expected = json!({ "name": "text", "in": "query", "required": false, "schema": schema });
    assert_eq!(text, Some(&expected));
    // The limits of a page are part of its type.
    let all = &file["paths"]["/v1/projects/{project}/notes/all"]["get"]["parameters"];
    let size = &all
        .as_array()
        .unwrap()
        .iter()
        .find(|one| one["name"] == "size");
    assert_eq!(size.unwrap()["schema"]["maximum"], 30);
}

/// A name in the file stands for one shape, wherever it comes from.
#[test]
fn types_that_share_a_name_and_types_with_two_shapes_are_told_apart() {
    let file = file();
    let body = |path: &str| {
        let content = &file["paths"][path]["post"]["requestBody"]["content"];
        follow(&file, &content["application/json"]["schema"])
    };
    let new_note = body(NOTES);
    assert_eq!(
        new_note["properties"]["title"]["description"],
        "Shown in lists."
    );
    let new_file = body("/v1/projects/{project}/files/{rest}");
    assert_eq!(new_file["required"], json!(["path"]));

    let sent = follow(&file, &new_note["properties"]["place"]);
    assert_eq!(sent["required"], json!(["city"]));
    let note = &file["components"]["schemas"]["Note"];
    let answered = follow(&file, &note["properties"]["place"]);
    assert_eq!(answered["required"], json!(["city", "floor"]));
    assert!(file["components"]["schemas"]["PageOfstring"].is_object());
}

/// What the file promises is what the server does, for requests and for answers.
#[tokio::test]
async fn the_file_and_the_server_agree() {
    let (file, server) = (file(), signed_in());
    let post = &file["paths"][NOTES]["post"];
    let body = &post["requestBody"]["content"]["application/json"]["schema"];
    let good = json!({ "title": "milk", "owner": "a@b.co", "place": { "city": "Rom" } });
    let mut requests = vec![(good.clone(), 201)];
    for (field, value, status) in [
        ("title", json!(""), 422),
        ("title", json!("é".repeat(10)), 201),
        ("title", json!("é".repeat(11)), 422),
        ("title", json!(5), 422),
        ("title", json!(null), 422),
        ("owner", json!("nobody"), 422),
        ("owner", json!(null), 201),
        ("place", json!({ "city": "Roma" }), 422),
        ("place", json!({ "city": "Rom", "floor": -1 }), 422),
        ("more", json!(true), 201),
    ] {
        let mut changed = good.clone();
        changed[field] = value;
        requests.push((changed, status));
    }
    for (value, status) in requests {
        let sent = request("POST", "/v1/projects/a/notes", &[JSON], value.to_string());
        let reply = send(&server, sent).await;
        assert_eq!(reply.status, status, "{value}: {}", reply.body);
        assert_eq!(agrees(&file, body, &value), status == 201, "{value}");
        answers_as_described(&file, post, reply.status, &reply.body);
    }

    for (uri, path, status) in [
        (
            "/v1/projects/a/notes/1",
            "/v1/projects/{project}/notes/{id}",
            200,
        ),
        (
            "/v1/projects/a/notes/2",
            "/v1/projects/{project}/notes/{id}",
            404,
        ),
        (
            "/v1/projects/a/notes/0",
            "/v1/projects/{project}/notes/{id}",
            422,
        ),
        (
            "/v1/projects/a/notes/x",
            "/v1/projects/{project}/notes/{id}",
            422,
        ),
        ("/v1/projects/a/notes?size=50", NOTES, 200),
        ("/v1/projects/a/notes?size=5&text=abc", NOTES, 200),
        ("/v1/projects/a/notes?size=5&text=ab", NOTES, 422),
        ("/v1/projects/a/notes?size=51", NOTES, 422),
        ("/v1/projects/a/notes", NOTES, 422),
        ("/v1/projects/longer/notes?size=5", NOTES, 422),
    ] {
        let reply = call(&server, "GET", uri, &[("authorization", "Bearer x")]).await;
        assert_eq!(reply.status, status, "{uri}: {}", reply.body);
        answers_as_described(&file, &file["paths"][path]["get"], status, &reply.body);
    }
    let reply = call(&server, "GET", "/v1/projects/a/notes?size=5", &[]).await;
    assert_eq!(reply.status, 401);
    answers_as_described(&file, &file["paths"][NOTES]["get"], 401, &reply.body);
}

fn signed_in() -> Service {
    async fn who(token: Token) -> Result<Option<Caller>> {
        Ok(token.0.map(Caller::new))
    }
    let mut clients = Clients::default();
    clients.caller(who);
    routes().connect(&clients).unwrap()
}

#[track_caller]
fn answers_as_described(file: &Value, operation: &Value, status: u16, body: &str) {
    let answers = &operation["responses"];
    let answer = answers.get(status.to_string());
    assert!(
        answer.is_some() || status >= 400,
        "{status} is not described"
    );
    let answer = answer.unwrap_or(&answers["default"]);
    let schema = &answer["content"]["application/json"]["schema"];
    let body: Value = serde_json::from_str(body).unwrap();
    assert!(agrees(file, schema, &body), "{status}: {body}");
}

/// Every error in the file links to this name, so a type of the app must not take it.
#[test]
fn a_type_of_the_app_does_not_take_the_place_of_the_errors() {
    #[derive(Serialize, JsonSchema)]
    struct ErrorResponse {
        own: bool,
    }
    async fn show() -> Json<ErrorResponse> {
        Json(ErrorResponse { own: true })
    }
    let file = Routes::new("/")
        .get("/", doc(show), Access::Public)
        .openapi(&OpenApi::new("Own", "1"));
    let answers = &file["paths"]["/"]["get"]["responses"];
    let schema = |status: &str| {
        let schema = &answers[status]["content"]["application/json"]["schema"];
        follow(&file, schema)["required"].clone()
    };
    assert_eq!(schema("200"), json!(["own"]));
    assert_eq!(schema("default"), json!(["error"]));
}

#[tokio::test]
async fn an_app_can_serve_the_file_and_keep_routes_out_of_it() {
    async fn secret() -> String {
        "only for our own services".into()
    }
    let inner = Routes::new("/internal").get("/", secret, Access::Public);
    let routes = Routes::new("/")
        .nest(inner.undocumented())
        .nest(files::routes())
        .serve_openapi("/openapi.json", &OpenApi::new("Files", "1"), Access::Public);
    assert_eq!(routes.undescribed(), [""; 0]);
    let server = connect(routes);
    let reply = call(&server, "GET", "/openapi.json", &[]).await;
    assert_eq!(reply.header("content-type"), "application/json");
    let file: Value = serde_json::from_str(&reply.body).unwrap();
    let paths: Vec<_> = file["paths"].as_object().unwrap().keys().collect();
    assert_eq!(paths, ["/files/{rest}"]);
    assert_eq!(call(&server, "GET", "/internal", &[]).await.status, 200);
}

#[test]
fn what_nothing_checks_is_left_out_and_reported() {
    async fn save(Path(_): Path<i64>, Json(_): Json<files::New>) {}
    async fn upload(_: Upload) {}
    let routes = Routes::new("/files")
        .put("/{id}", save, Access::Public)
        .post("/", doc(upload), Access::Public);
    let file = routes.openapi(&OpenApi::new("Files", "1"));
    let put = &file["paths"]["/files/{id}"]["put"];
    assert_eq!(put.get("requestBody"), None);
    assert_eq!(put["parameters"][0]["schema"], json!({ "type": "string" }));
    assert_eq!(
        routes.undescribed(),
        [
            "route PUT /files/{id}: its body is read by `Json<New>`, not `ValidJson`",
            "route PUT /files/{id}: its address is read by `Path`, not `ValidPath`",
            "route PUT /files/{id}: its answer needs `doc` around the handler",
            "route POST /files: the fields of its form need `Doc::file` or `Doc::text`",
        ]
    );
}

/// What an operation or an answer says is in its own place in the file, beside what the types say.
#[tokio::test]
async fn a_route_can_say_what_its_types_do_not() {
    #[derive(Serialize, JsonSchema)]
    struct Conflict {
        newest: u32,
    }
    /// Save a note.
    ///
    /// The old one is **gone**.
    #[api(
        operation_id = "saveNote",
        tags = ["notes", "admin"],
        deprecated,
        params(
            ("x-try" = u32, Header, required),
            ("theme", Cookie, description = "Colors", example = "dark"),
        ),
        examples("short" = json!({ "path": "a" })),
        responses(
            (status = 200, headers(("etag", description = "Its version")), example = json!("a")),
            (status = StatusCode::OK, content_type = "text/csv"),
            (status = 201, body = u64, description = "It is new"),
            (status = 409, body = Conflict),
            (status = 422, description = "The path is taken"),
        ),
        edit = |operation| operation["x-cost"] = 5.into(),
    )]
    async fn save(ValidJson(new): ValidJson<files::New>) -> Json<String> {
        Json(new.path)
    }
    // It is still a function.
    let new = files::New { path: "a".into() };
    assert_eq!(save(ValidJson(new)).await.0, "a");
    let routes = Routes::new("/")
        .put("/", doc!(save), Access::Public)
        .tag("not this one");
    let file = routes.openapi(&OpenApi::new("Notes", "1"));
    let put = &file["paths"]["/"]["put"];
    assert_eq!(put["summary"], "Save a note.");
    assert_eq!(put["description"], "The old one is **gone**.");
    assert_eq!(put["operationId"], "saveNote");
    assert_eq!(put["tags"], json!(["notes", "admin"]));
    assert_eq!(put["deprecated"], true);
    assert_eq!(put["x-cost"], 5);
    let tries = json!({ "type": "integer", "format": "uint32", "minimum": 0 });
    let theme = json!({ "type": "string" });
    assert_eq!(
        put["parameters"],
        json!([
            { "name": "x-try", "in": "header", "required": true, "schema": tries },
            {
                "name": "theme", "in": "cookie", "required": false, "schema": theme,
                "description": "Colors", "example": "dark",
            },
        ])
    );
    let body = &put["requestBody"]["content"]["application/json"];
    assert_eq!(body["examples"]["short"]["value"], json!({ "path": "a" }));
    assert!(agrees(
        &file,
        &body["schema"],
        &body["examples"]["short"]["value"]
    ));

    let answers = &put["responses"];
    let ok = &answers["200"];
    let kinds: Vec<_> = ok["content"].as_object().unwrap().keys().collect();
    assert_eq!(kinds, ["application/json", "text/csv"]);
    assert_eq!(
        ok["content"]["application/json"]["examples"]["example"]["value"],
        "a"
    );
    assert_eq!(ok["headers"]["etag"]["description"], "Its version");
    assert_eq!(answers["201"]["description"], "It is new");
    let conflict = follow(
        &file,
        &answers["409"]["content"]["application/json"]["schema"],
    );
    assert_eq!(conflict["required"], json!(["newest"]));
    // In place of what dayzero says about this status.
    assert_eq!(answers["422"]["description"], "The path is taken");
}

#[test]
fn bodies_that_are_not_json_are_described_too() {
    #[api(form(
        ("picture", File),
        ("small", File, optional),
        ("title", Text),
        ("note", Text, optional),
    ))]
    async fn upload(_: Upload) {}
    #[api(
        request_body(content_type = "text/csv"),
        request_body(content = files::New, content_type = "application/xml"),
    )]
    async fn read(_: Body) {}
    async fn sign_up(ValidForm(_): ValidForm<files::New>) {}
    let routes = Routes::new("/")
        .post("/upload", doc!(upload), Access::Public)
        .post("/read", doc!(read), Access::Public)
        .post("/form", doc(sign_up), Access::Public);
    assert_eq!(routes.undescribed(), [""; 0]);
    let file = routes.openapi(&OpenApi::new("Files", "1"));
    let content = |path: &str| &file["paths"][path]["post"]["requestBody"]["content"];

    let form = &content("/upload")["multipart/form-data"]["schema"];
    assert_eq!(form["required"], json!(["picture", "title"]));
    assert_eq!(form["properties"]["note"], json!({ "type": "string" }));
    assert!(form["properties"]["small"]["contentMediaType"].is_string());

    assert_eq!(content("/read")["text/csv"], json!({}));
    for schema in [
        &content("/read")["application/xml"]["schema"],
        &content("/form")["application/x-www-form-urlencoded"]["schema"],
    ] {
        assert_eq!(follow(&file, schema)["required"], json!(["path"]));
    }
}

#[tokio::test]
async fn a_form_has_to_keep_its_rules() {
    async fn sign_up(ValidForm(group): ValidForm<notes::Group>) -> String {
        group.project
    }
    let server = connect(Routes::new("/").post("/", sign_up, Access::Public));
    let form = ("content-type", "application/x-www-form-urlencoded");
    for (body, status) in [("project=short", 200), ("project=longer", 422), ("", 422)] {
        let reply = send(&server, request("POST", "/", &[form], body.to_owned())).await;
        assert_eq!(reply.status, status, "{body}: {}", reply.body);
    }
}

fn about() -> OpenApi {
    OpenApi::new("Notes", "1.0")
        .description("Write notes.")
        .terms("https://example.com/terms")
        .contact("Support", "help@example.com")
        .license("MIT", "https://example.com/license")
        .server("https://api.example.com", "Production")
        .server("https://test.example.com", "Test")
        .tag("notes", "All about notes")
        .docs("https://example.com/docs", "The guide")
        .sign_in("key", SignIn::header("x-key").description("From support"))
        .sign_in(
            "people",
            SignIn::oauth2("https://example.com/in", "https://example.com/token")
                .scope("notes:write", "Write notes"),
        )
        .webhook::<notes::Place>("place.new", "There is a new place")
        .edit(|all| all["x-team"] = "notes".into())
}

#[test]
fn the_file_says_what_holds_for_the_whole_api() {
    let file = routes().openapi(&about());
    let info = &file["info"];
    assert_eq!(info["description"], "Write notes.");
    assert_eq!(info["termsOfService"], "https://example.com/terms");
    assert_eq!(info["contact"]["email"], "help@example.com");
    assert_eq!(info["license"]["name"], "MIT");
    assert_eq!(file["servers"][1]["url"], "https://test.example.com");
    assert_eq!(file["tags"][0]["description"], "All about notes");
    assert_eq!(file["externalDocs"]["url"], "https://example.com/docs");
    assert_eq!(file["x-team"], "notes");

    // One of them is enough, and `bearer` is no longer among them.
    let upload = &file["paths"]["/v1/projects/{project}/notes/file"]["put"];
    assert_eq!(
        upload["security"],
        json!([{ "key": ["notes:write"] }, { "people": ["notes:write"] }])
    );
    let ways = &file["components"]["securitySchemes"];
    assert_eq!(ways["key"]["in"], "header");
    let flow = &ways["people"]["flows"]["authorizationCode"];
    assert_eq!(flow["scopes"]["notes:write"], "Write notes");
    assert_eq!(ways.as_object().unwrap().len(), 2);

    // The app writes a webhook, so it has the shape of an answer.
    let hook = &file["webhooks"]["place.new"]["post"]["requestBody"];
    let place = follow(&file, &hook["content"]["application/json"]["schema"]);
    assert_eq!(place["required"], json!(["city", "floor"]));
}

#[tokio::test]
async fn the_file_can_be_yaml() {
    let routes = files::routes();
    let file = routes.openapi(&about());
    let server = connect(routes.serve_openapi("/openapi.yaml", &about(), Access::Public));
    let reply = call(&server, "GET", "/files/openapi.yaml", &[]).await;
    assert_eq!(reply.header("content-type"), "application/yaml");
    let read: Value = serde_yaml::from_str(&reply.body).unwrap();
    assert_eq!(read, file);
}
