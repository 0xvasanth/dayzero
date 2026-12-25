//! The structure checks on small workspaces, with attempts to get around them.
#![cfg(feature = "arch")]

#[path = "support/arch/mod.rs"]
mod support;

use dayzero::testing::structure::{ArchError, Finding, Workspace};
use support::{Fixture, ids};

const API: &[&str] = &["api::**", "!api::{Crate}Service"];

/// A service with an `api` and private-by-convention `helpers`.
const SHOP: &str = "
    pub mod api {
        pub trait ShopCartApi {}
        pub struct ShopCartService;
        impl ShopCartService { pub fn new() -> Self { Self } }
        pub struct Order;
        pub fn build() {}
    }
    pub mod helpers {
        pub fn salt() -> u8 { 1 }
        pub const SALT: u8 = 1;
        pub trait Codec { fn id() -> u8 { 1 } }
        pub mod deep { pub fn dig() {} }
    }
    #[macro_export] macro_rules! shop_macro { () => {} }
";

/// The shop, and an `orders` service that depends on it with this code.
fn orders(files: &[(&str, &str)]) -> Fixture {
    // Cargo allows only one name for a dependency.
    let dependency = if files[0].1.contains("renamed") {
        "renamed = { path = '../shop-cart', package = 'shop-cart' }"
    } else {
        "shop-cart = { path = '../shop-cart' }"
    };
    Fixture::new(&[])
        .krate("shop-cart", "service", "", &[("src/lib.rs", SHOP)])
        .krate(
            "orders",
            "service",
            &format!("[dependencies]\n{dependency}\n"),
            files,
        )
}

/// What `foreign` finds in `orders` when its `lib.rs` is this.
fn foreign(source: &str) -> Vec<String> {
    foreign_in(&orders(&[("src/lib.rs", source)]))
}

fn foreign_in(fixture: &Fixture) -> Vec<String> {
    let ws = fixture.load().unwrap();
    let services = ws.role("service").unwrap();
    let found = services.foreign(&services, API);
    let strip = |id: &str| id.strip_prefix("orders: ").unwrap().to_string();
    found.iter().map(|finding| strip(&finding.id)).collect()
}

#[test]
fn another_service_can_be_used_through_its_api() {
    let allowed = [
        "use shop_cart::api::{Order, ShopCartApi}; fn f(s: &dyn shop_cart::api::ShopCartApi) {}",
        "use shop_cart::api; fn f() { api::build(); }",
        "use shop_cart::api as shop; fn f() -> shop::Order { shop::Order }",
        "use renamed as r; fn f() { r::api::build(); }",
        "use shop_cart::{self, api::Order}; fn f() { shop_cart::api::build(); }",
        // The same name, but not the other crate.
        "mod shop_cart { pub fn helpers() {} } fn f() { shop_cart::helpers(); }",
        "mod inner { pub mod shop_cart { pub fn x() {} } } use inner::shop_cart; \
         fn f() { shop_cart::x(); }",
        "fn f(shop_cart: u8) -> u8 { shop_cart + 1 }",
        "/// shop_cart::helpers::salt\nfn f() { let _ = \"shop_cart::helpers::salt\"; }",
    ];
    for source in allowed {
        let fixture = orders(&[("src/lib.rs", source)]);
        fixture.assert_compiles();
        assert_eq!(foreign_in(&fixture), [""; 0], "{source}");
    }
}

/// Each of these compiles, and each reaches the helpers of another service.
#[test]
fn reaching_past_the_api_is_found_however_it_is_written() {
    const SALT: &str = "shop_cart::helpers::salt";
    let cases: &[(&str, &[&str])] = &[
        ("use shop_cart::helpers::salt;", &[SALT]),
        ("fn f() { ::shop_cart::helpers::salt(); }", &[SALT]),
        ("use shop_cart::{api::Order, helpers::{salt}};", &[SALT]),
        // Renames
        ("use renamed::helpers::salt;", &[SALT]),
        (
            "use shop_cart as s; fn f() { s::helpers::salt(); }",
            &[SALT],
        ),
        (
            "extern crate shop_cart as s; mod m { fn f() { s::helpers::salt(); } }",
            &[SALT],
        ),
        (
            "use {shop_cart as a}; mod m { use super::a as b; fn f() { b::helpers::salt(); } }",
            &[SALT],
        ),
        (
            "use shop_cart as r#type; fn f() { r#type::helpers::salt(); }",
            &[SALT],
        ),
        // Through another module's import
        (
            "use shop_cart; mod m { fn f() { crate::shop_cart::helpers::salt(); } }",
            &[SALT],
        ),
        (
            "mod a { pub use shop_cart as s; } mod b { pub use super::a::*; } \
             fn f() { b::s::helpers::salt(); }",
            &[SALT, "pub use shop_cart"],
        ),
        // Globs
        ("use shop_cart::*;", &["shop_cart::<glob>"]),
        ("use shop_cart::api::*;", &["shop_cart::api::<glob>"]),
        (
            "fn f() { use shop_cart::helpers::*; }",
            &["shop_cart::helpers::<glob>"],
        ),
        // Inside functions, types and attributes
        (
            "fn f() { use shop_cart as s; s::helpers::salt(); }",
            &[SALT],
        ),
        (
            "fn f<T: shop_cart::helpers::Codec>() {}",
            &["shop_cart::helpers::Codec"],
        ),
        (
            "struct A; impl shop_cart::helpers::Codec for A {} \
             fn f() -> u8 { <A as shop_cart::helpers::Codec>::id() }",
            &["shop_cart::helpers::Codec", "shop_cart::helpers::Codec::id"],
        ),
        (
            "static X: [u8; shop_cart::helpers::SALT as usize] = [0];",
            &["shop_cart::helpers::SALT"],
        ),
        // Macros
        (
            "fn f() { assert!(shop_cart::helpers::salt() > 0); }",
            &[SALT],
        ),
        (
            "fn f() { println!(\"{}\", [::shop_cart :: helpers :: salt()].len()); }",
            &[SALT],
        ),
        (
            "macro_rules! m { () => { shop_cart::helpers::salt() } } fn f() { m!(); }",
            &[SALT],
        ),
        (
            "macro_rules! m { ($($t:tt)*) => { $($t)* } } \
             m! { use shop_cart as s; fn f() { s::helpers::salt(); } }",
            &[SALT],
        ),
        (
            "macro_rules! m { ($($t:tt)*) => { $($t)* } } \
             m! { use shop_cart::{helpers::{salt, deep::*}}; }",
            &[SALT, "shop_cart::helpers::deep::<glob>"],
        ),
        (
            "macro_rules! m { ($($t:tt)*) => { $($t)* } } \
             m! { pub mod x { use super::*; fn f() { shop_cart::helpers::salt(); } } }",
            &[SALT],
        ),
        (
            "fn f() { shop_cart::shop_macro!(); }",
            &["shop_cart::shop_macro"],
        ),
        // A decoy with the crate's name that is never compiled, or is elsewhere
        (
            "#[cfg(any())] mod shop_cart {} fn f() { shop_cart::helpers::salt(); }",
            &[SALT],
        ),
        (
            "fn decoy() { mod shop_cart {} } fn f() { shop_cart::helpers::salt(); }",
            &[SALT],
        ),
        // The struct instead of the trait
        (
            "use shop_cart::api::ShopCartService as Shop; fn f() { Shop::new(); }",
            &[
                "shop_cart::api::ShopCartService",
                "shop_cart::api::ShopCartService::new",
            ],
        ),
        // Handing the whole crate on to others
        ("pub use shop_cart as everything;", &["pub use shop_cart"]),
    ];
    for (source, expected) in cases {
        let fixture = orders(&[("src/lib.rs", source)]);
        fixture.assert_compiles();
        assert_eq!(foreign_in(&fixture), *expected, "{source}");
    }
    // Needs a derive macro to compile.
    let with = "struct A { #[serde(with = \"shop_cart::helpers\")] a: u8 }";
    assert_eq!(foreign(with), ["shop_cart::helpers"]);
}

#[test]
fn code_in_other_files_is_followed_like_the_compiler_does() {
    let call = "pub fn f() { shop_cart::helpers::salt(); }";
    let files = [
        ("plain", "mod a;", "src/a.rs"),
        ("directory", "mod a;", "src/a/mod.rs"),
        (
            "outside src",
            "#[path = \"../hidden/x.rs\"] mod a;",
            "hidden/x.rs",
        ),
        (
            "cfg_attr",
            "#[cfg_attr(all(), path = \"y.txt\")] mod a;",
            "src/y.txt",
        ),
        ("inline parent", "mod a { mod b; }", "src/a/b.rs"),
        (
            "custom inline",
            "#[path = \"q\"] mod a { mod b; }",
            "src/q/b.rs",
        ),
        (
            "path in inline",
            "mod a { #[path = \"z.rs\"] mod b; }",
            "src/a/z.rs",
        ),
        ("include", "include!(\"../inc/a.in\");", "inc/a.in"),
        ("raw name", "mod r#type;", "src/type.rs"),
        (
            "in a macro",
            "macro_rules! m { ($($t:tt)*) => { $($t)* } } m! { #[path = \"w.rs\"] pub mod a; }",
            "src/w.rs",
        ),
        ("other binary", "", "src/bin/tool.rs"),
    ];
    for (what, root, file) in files {
        let main = "pub fn main() { shop_cart::helpers::salt(); }";
        let text = if file.contains("bin") { main } else { call };
        let fixture = orders(&[("src/lib.rs", root), (file, text)]);
        fixture.assert_compiles();
        let ws = fixture.load().unwrap();
        let services = ws.role("service").unwrap();
        let found = services.foreign(&services, API);
        assert_eq!(ids(&found), ["orders: shop_cart::helpers::salt"], "{what}");
        let at = if what == "include" {
            "src/lib.rs"
        } else {
            file
        };
        assert_eq!(found[0].at, format!("crates/orders/{at}"), "{what}");
    }
    // A child of a file that is not mod.rs.
    let nested = orders(&[
        ("src/lib.rs", "mod a;"),
        ("src/a.rs", "mod b; #[path = \"c.rs\"] mod d;"),
        ("src/a/b.rs", "use shop_cart::helpers::salt;"),
        ("src/c.rs", "use shop_cart::helpers::SALT;"),
    ]);
    nested.assert_compiles();
    assert_eq!(
        foreign_in(&nested),
        ["shop_cart::helpers::salt", "shop_cart::helpers::SALT"]
    );
}

/// `orders` with this code, and a `core-lib` that hands the shop's helpers on. The import of
/// everything in it does not name the shop, so only the use of a helper gives it away.
fn orders_through_core(source: &str) -> Fixture {
    let source = format!("use core_lib::*; {source}");
    let fixture = orders(&[("src/lib.rs", &source)]).krate(
        "core-lib",
        "core",
        "[dependencies]\nshop-cart = { path = '../shop-cart' }\n",
        &[(
            "src/lib.rs",
            "pub use shop_cart::helpers::{Codec, SALT, salt};",
        )],
    );
    let manifest = "crates/orders/Cargo.toml";
    let text = std::fs::read_to_string(fixture.path().join(manifest)).unwrap();
    fixture.write(
        manifest,
        &format!("{text}core-lib = {{ path = '../core-lib' }}\n"),
    );
    fixture
}

#[test]
fn a_lone_name_in_a_macro_call_is_followed_through_the_import_of_everything() {
    const SALT: &str = "shop_cart::helpers::salt";
    const CONST: &str = "shop_cart::helpers::SALT";
    let cases = [
        // The same outside a macro, to compare with.
        ("fn f() -> bool { salt() > 0 }", SALT),
        ("fn f() { assert!(salt() > 0); }", SALT),
        ("fn f() { println!(\"{}\", [1, salt()].len()); }", SALT),
        ("fn f() { assert_eq!(SALT, 1); }", CONST),
        ("fn f() { assert!(SALT==1); }", CONST),
        ("fn f() { assert!((0..SALT).len() == 1); }", CONST),
        ("fn f() -> bool { matches!(1, SALT) }", CONST),
        (
            "macro_rules! m { () => { match 1 { SALT => 1, _ => 2 } } } fn f() -> u8 { m!() }",
            CONST,
        ),
        (
            "fn f<T: core_lib::Codec>() { println!(\"{}\", <T as Codec>::id()); }",
            "shop_cart::helpers::Codec",
        ),
    ];
    for (source, expected) in cases {
        let fixture = orders_through_core(source);
        fixture.assert_compiles();
        assert_eq!(foreign_in(&fixture), [expected], "{source}");
    }
}

/// They are no more the shop's `salt` in a macro than they are outside one.
#[test]
fn a_field_a_label_or_a_new_item_in_a_macro_call_is_not_the_import_of_that_name() {
    const JAR: &str = "#[derive(Debug, Default)] struct Jar { salt: u8 } \
                       impl Jar { fn salt(&self) -> u8 { self.salt } }";
    let cases = [
        "fn f(jar: Jar) { println!(\"{} {}\", jar.salt, jar.salt()); }",
        "fn f() { println!(\"{:?}\", Jar { salt: 1 }); }",
        "fn f() { println!(\"{salt}\", salt = 1); }",
        "macro_rules! m { ($($t:tt)*) => { $($t)* } } m! { fn f<'salt>(jar: &'salt Jar) {} }",
        "macro_rules! m { ($($t:tt)*) => { $($t)* } } m! { struct Codec; fn salt() {} }",
    ];
    for source in cases {
        let fixture = orders_through_core(&format!("{JAR} {source}"));
        fixture.assert_compiles();
        assert_eq!(foreign_in(&fixture), [""; 0], "{source}");
    }
}

#[test]
fn a_crate_in_between_does_not_hide_what_it_re_exports() {
    let fixture = orders(&[(
        "src/lib.rs",
        "use core_lib::prelude::*; fn a() { helpers::salt(); } \
         fn b() { core_lib::shop::helpers::deep::dig(); } fn c() { core_lib::own(); }",
    )])
    .krate(
        "core-lib",
        "core",
        "[dependencies]\nshop-cart = { path = '../shop-cart' }\n",
        &[(
            "src/lib.rs",
            "pub use shop_cart as shop; pub mod prelude { pub use shop_cart::helpers; } \
             pub fn own() {}",
        )],
    );
    fixture.write(
        "crates/orders/Cargo.toml",
        "[package]\nname = 'orders'\nedition = '2024'\n[package.metadata.dayzero]\n\
         role = 'service'\n[dependencies]\ncore-lib = { path = '../core-lib' }\n",
    );
    fixture.assert_compiles();
    assert_eq!(
        foreign_in(&fixture),
        ["shop_cart::helpers::salt", "shop_cart::helpers::deep::dig"]
    );
    // And the crate in between is caught itself, if it is checked.
    let ws = fixture.load().unwrap();
    let found = ws
        .role("core")
        .unwrap()
        .foreign(&ws.role("service").unwrap(), API);
    assert_eq!(
        ids(&found),
        [
            "core-lib: pub use shop_cart",
            "core-lib: shop_cart::helpers"
        ]
    );
}

#[test]
fn code_that_cannot_be_followed_is_a_finding() {
    let cases = [
        (
            "include!(concat!(env!(\"OUT_DIR\"), \"/x.rs\"));",
            "cannot follow include!(concat!(env!(\"OUT_DIR\"),\"/x.rs\"))",
        ),
        (
            "macro_rules! m { ($n:ident) => { mod $n; } } m!(a);",
            "cannot follow mod named by a macro",
        ),
        (
            "#[cfg(windows)] mod win;",
            "cannot follow mod win has no file",
        ),
    ];
    for (source, expected) in cases {
        assert_eq!(foreign(source), [expected]);
        // `cycles` would miss dependencies in the same code.
        let fixture = Fixture::new(&[]).krate(
            "orders",
            "service",
            "",
            &[("src/lib.rs", "mod a;"), ("src/a.rs", source)],
        );
        let ws = fixture.load().unwrap();
        assert_eq!(ids(&ws.all().cycles("")), [format!("orders: {expected}")]);
    }
}

#[test]
fn loading_fails_rather_than_leaving_something_out() {
    let source = |lib: &str| orders(&[("src/lib.rs", lib)]).load();
    for lib in [
        "mod missing;",
        "fn broken( {}",
        "#[path = \"lib.rs\"] mod a;",
    ] {
        let error = source(lib).unwrap_err();
        assert!(
            matches!(error, ArchError::Source { .. }),
            "{lib}: {error:?}"
        );
        assert!(error.to_string().contains("lib.rs"), "{error}");
    }

    let shop = |role: &str| Fixture::new(&[]).krate("shop", role, "", &[("src/lib.rs", "")]);
    let error = shop("servcie").load().unwrap_err().to_string();
    assert!(
        error.contains("shop") && error.contains("servcie"),
        "{error}"
    );
    let without = Fixture::new(&[
        ("crates/shop/Cargo.toml", "[package]\nname = 'shop'\n"),
        ("crates/shop/src/lib.rs", ""),
    ]);
    let error = without.load().unwrap_err();
    assert!(matches!(&error, ArchError::Role(text) if text.contains("shop")));
    // Not using roles at all is fine, and then asking for one is not.
    let ws = Workspace::load(without.path().join("crates/shop"), &[]).unwrap();
    assert_eq!(ws.all().iter().count(), 1);
    assert!(ws.role("service").is_err());
    assert!(shop("service").load().unwrap().role("servcie").is_err());

    let nowhere = Workspace::load(without.path().join("nowhere"), &[]).unwrap_err();
    assert!(matches!(nowhere, ArchError::Metadata(_)), "{nowhere:?}");
}

#[test]
fn only_named_crates_and_modules_are_allowed() {
    let fixture = Fixture::new(&[])
        .krate("base", "core", "", &[("src/lib.rs", "")])
        .krate("extra", "core", "", &[("src/lib.rs", "")])
        .krate(
            "app",
            "app",
            "",
            &[
                (
                    "src/main.rs",
                    "mod routes; mod cart; mod inline {} #[path = \"x.rs\"] mod wiring; \
                  #[cfg_attr(unix, path = \"x.rs\")] mod other; thread_local! {} fn main() {}",
                ),
                ("src/routes.rs", "mod inner {}"),
                ("src/cart.rs", ""),
                ("src/other.rs", ""),
                ("src/x.rs", ""),
            ],
        );
    let ws = fixture.load().unwrap();
    let extra = ws.role("core").unwrap().names(&["base"]);
    assert_eq!(
        extra,
        [Finding::new(
            "extra: extra crate",
            "crates/extra/Cargo.toml"
        )]
    );

    let allowed = ["mod routes", "mod inline", "mod wiring", "mod other"];
    let found = ws.role("app").unwrap().modules(&allowed);
    assert_eq!(
        ids(&found),
        [
            "app: mod cart",
            "app: mod inline (inline)",
            "app: mod wiring (path)",
            "app: mod other (path)",
            "app: macro call thread_local"
        ]
    );
    assert_eq!(found[0].at, "crates/app/src/main.rs");
}

#[test]
fn only_allowed_items_are_public() {
    let lib = "
        pub mod api; pub mod adapters { } #[path = \"x.rs\"] pub mod x;
        mod storage; pub(crate) mod hidden {} pub(in crate) fn no() {}
        pub use api::build; pub use api::{build as make, *}; pub use ::std::fmt;
        pub fn f() {} pub struct S; pub enum E {} pub union U { a: u8 } pub trait T {}
        pub type A = u8; pub const C: u8 = 0; pub static X: u8 = 0;
        pub extern crate std as other; include!(\"items.in\"); struct Private; impl Private {}
        macro_rules! private { () => {} }
        unsafe extern \"C\" { pub fn abort() -> !; }
    ";
    let api = "
        pub use crate::types::{A, B as C}; pub use crate::types::*; pub use crate::helpers::salt;
        pub trait ShopCartApi {} pub trait ShopCartApi2 {} pub trait OrdersApi {}
        pub fn build() {} pub fn extra() {}
    ";
    let fixture = Fixture::new(&[]).krate(
        "shop-cart",
        "service",
        "",
        &[
            ("src/lib.rs", lib),
            ("src/api.rs", api),
            ("src/x.rs", ""),
            ("src/items.in", "pub fn generated() {}"),
            (
                "src/storage.rs",
                "#[macro_export] macro_rules! leak { () => {} }",
            ),
        ],
    );
    let ws = fixture.load().unwrap();
    let services = ws.role("service").unwrap();
    let found = services.exports(
        "",
        &["pub mod api", "pub mod adapters", "pub use api::build"],
    );
    let expected = [
        "pub mod adapters (inline)",
        "pub mod x (path)",
        "pub use api::build as make",
        "pub use api::<glob>",
        "pub use ::std::fmt",
        "pub fn f",
        "pub struct S",
        "pub enum E",
        "pub union U",
        "pub trait T",
        "pub type A",
        "pub const C",
        "pub static X",
        "pub extern crate std as other",
        "macro call include",
        "pub fn generated",
        "extern block",
        "pub macro leak",
    ];
    assert_eq!(
        ids(&found),
        expected.map(|item| format!("shop-cart: {item}"))
    );
    assert_eq!(found.last().unwrap().at, "crates/shop-cart/src/storage.rs");

    let allowed = [
        "pub trait {Crate}Api",
        "pub fn build",
        "pub use crate::types::*",
    ];
    let found = services.exports("api", &allowed);
    let expected = [
        "pub use crate::types::B as C",
        "pub use crate::types::<glob>",
        "pub use crate::helpers::salt",
        "pub trait ShopCartApi2",
        "pub trait OrdersApi",
        "pub fn extra",
    ];
    assert_eq!(
        ids(&found),
        expected.map(|item| format!("shop-cart: {item}"))
    );
    assert_eq!(found[0].at, "crates/shop-cart/src/api.rs");

    let missing = services.exports("apis", &[]);
    assert_eq!(ids(&missing), ["shop-cart: no module apis"]);
}

/// A name can be reached through many `*` imports in many ways. Trying them all would
/// take forever.
#[test]
fn modules_that_all_import_each_other_do_not_take_forever() {
    let count = 40;
    let globs: String = (0..count)
        .map(|n| format!("pub use super::m{n}::*; "))
        .collect();
    let modules: String = (0..count)
        .map(|n| format!("pub mod m{n} {{ {globs} fn f{n}() {{ salt(); missing{n}(); }} }} "))
        .collect();
    let source = format!("{modules} mod last {{ pub use shop_cart::helpers::salt; }} use m0::*;");
    let source = source.replacen("pub mod m39 {", "pub mod m39 { pub use super::last::*;", 1);
    let fixture = orders(&[("src/lib.rs", &source)]);
    let started = std::time::Instant::now();
    assert_eq!(foreign_in(&fixture), ["shop_cart::helpers::salt"]);
    assert!(started.elapsed().as_secs() < 20, "{:?}", started.elapsed());
}

/// The cycles among the children of `services` when they hold this.
fn cycles(services: &[(&str, &str)]) -> Vec<String> {
    let mut lib = String::new();
    for (name, code) in services {
        lib.push_str(&format!("pub mod {name} {{ {code} }}\n"));
    }
    let lib = format!("pub mod services {{ {lib} pub use cart::Total; pub fn shared() {{}} }}");
    let fixture = Fixture::new(&[]).krate("app", "app", "", &[("src/lib.rs", &lib)]);
    fixture.assert_compiles();
    let ws = fixture.load().unwrap();
    let found = ws.all().cycles("services");
    let ids = ids(&found).into_iter();
    ids.map(|id| id.strip_prefix("app: ").unwrap().to_string())
        .collect()
}

#[test]
fn only_dependencies_inside_a_cycle_are_reported() {
    let cart = "pub struct Total; pub fn add() {}";
    let found = cycles(&[
        ("auth", "pub fn g() {} use crate::services::plugin;"),
        (
            "cart",
            "pub struct Total; fn f() { crate::services::auth::g(); }",
        ),
        ("plugin", "use super::{cart::Total as T, shared};"),
        ("reports", "use super::auth; use super::cart;"),
    ]);
    assert_eq!(found, ["auth -> plugin", "cart -> auth", "plugin -> cart"]);

    let down = [("auth", "use super::cart::add;"), ("cart", cart)];
    assert_eq!(cycles(&down), [""; 0]);
}

/// `cart` uses `auth`, so whichever way `auth` uses `cart` closes a cycle.
#[test]
fn a_dependency_counts_however_it_is_written() {
    let cart = "pub struct Total; pub fn add() {} use super::auth;";
    let ways = [
        "use super::cart::add;",
        "use super::cart as c;",
        "fn f() { super::super::services::cart::add(); }",
        "mod deep { fn f() { use super::super::cart; cart::add(); } }",
        // A re-export from the parent, by name and through a glob
        "use super::Total;",
        "use crate::services::*; fn f(t: Total) {}",
        "use crate::services::*; fn f() { println!(\"{}\", size_of::<Total>()); }",
        "use super::cart::*;",
        "fn f() { println!(\"{:?}\", crate::services::cart::add()); }",
        "macro_rules! m { () => { $crate::services::cart::add() } } fn f() { m!(); }",
    ];
    for auth in ways {
        assert_eq!(
            cycles(&[("auth", auth), ("cart", cart)]),
            ["auth -> cart", "cart -> auth"],
            "{auth}"
        );
    }
    // A variable that has the name of a module, and what the parent itself defines.
    let innocent = "use super::*; fn f() { let cart = 1; let _ = cart + 1; shared(); }";
    assert_eq!(cycles(&[("auth", innocent), ("cart", cart)]), [""; 0]);
}

#[test]
fn cycles_at_the_crate_root_and_a_missing_module() {
    let fixture = Fixture::new(&[]).krate(
        "app",
        "app",
        "",
        &[
            ("src/main.rs", "mod a; mod b; mod c { } fn main() {}"),
            ("src/a.rs", "mod inner;"),
            ("src/a/inner.rs", "use crate::b::B;"),
            ("src/b.rs", "pub struct B; use crate::a;"),
        ],
    );
    let ws = fixture.load().unwrap();
    let found = ws.all().cycles("");
    assert_eq!(ids(&found), ["app: a -> b", "app: b -> a"]);
    assert_eq!(found[0].at, "crates/app/src/a/inner.rs");
    assert_eq!(ids(&ws.all().cycles("servics")), ["app: no module servics"]);
}

#[test]
fn crates_must_inherit_the_lints() {
    let bare = |name: &str, lints: &str| {
        format!("[package]\nname = '{name}'\n[package.metadata.dayzero]\nrole = 'core'\n{lints}")
    };
    let fixture = Fixture::new(&[
        ("crates/none/Cargo.toml", &bare("none", "")),
        ("crates/none/src/lib.rs", ""),
        (
            "crates/own/Cargo.toml",
            &bare("own", "[lints.rust]\nunused = 'allow'\n"),
        ),
        ("crates/own/src/lib.rs", ""),
        (
            "crates/comment/Cargo.toml",
            &bare("comment", "# [lints]\n# workspace = true\n"),
        ),
        ("crates/comment/src/lib.rs", ""),
    ])
    .krate("good", "core", "", &[("src/lib.rs", "")]);
    let found = fixture.load().unwrap().all().lints();
    assert_eq!(
        ids(&found),
        ["comment", "none", "own"].map(|name| format!("{name}: missing [lints] workspace = true"))
    );
}

#[test]
fn an_allowlist_accepts_what_is_listed_and_can_only_shrink() {
    let fixture = Fixture::new(&[]).krate("a", "core", "", &[("src/lib.rs", "pub fn old() {}")]);
    let ws = fixture.load().unwrap();
    let check = || {
        let found = ws.all().exports("", &[]);
        let run = || ws.assert_clean("exports", "nothing is public", found);
        let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(run)).err()?;
        Some(panic.downcast_ref::<String>().unwrap().clone())
    };
    let message = check().expect("nothing is listed");
    for part in [
        "exports: nothing is public",
        "a: pub fn old  (crates/a/src/lib.rs)",
    ] {
        assert!(message.contains(part), "{message}");
    }
    let list = "architecture/allowlists/exports.txt";
    fixture.write(list, "# before 2026\na: pub fn old # remove in May\n");
    assert_eq!(check(), None);
    fixture.write(list, "a: pub fn old\na: pub fn gone\n");
    let message = check().expect("a listed finding is gone");
    assert!(
        message.contains(list) && message.contains("a: pub fn gone"),
        "{message}"
    );
    assert!(!message.contains("a: pub fn old"), "{message}");
    // A list that cannot be read must not count as an empty one.
    std::fs::write(fixture.path().join(list), [0xff, 0xfe]).unwrap();
    assert!(check().unwrap().contains("cannot read"));
}

#[test]
fn a_custom_check_sees_modules_items_and_followed_paths() {
    let fixture = Fixture::new(&[]).krate(
        "app",
        "app",
        "[dependencies]\nserde_json = '1'\n",
        &[
            (
                "src/lib.rs",
                "mod a; mod b { pub use serde_json as j; pub fn helper() {} }",
            ),
            (
                "src/a.rs",
                "use crate::b::{j, helper}; fn f() { j::to_string(&1); helper(); Vec::<u8>::new(); }",
            ),
        ],
    );
    let ws = fixture.load().unwrap();
    let app = ws.all().iter().next().unwrap();
    assert_eq!((app.name(), app.role()), ("app", Some("app")));
    let modules: Vec<_> = app.modules().map(|m| (m.path(), m.file())).collect();
    assert_eq!(
        modules,
        [
            (String::new(), "crates/app/src/lib.rs"),
            ("a".into(), "crates/app/src/a.rs"),
            ("b".into(), "crates/app/src/lib.rs"),
        ]
    );
    let a = app.modules().nth(1).unwrap();
    assert_eq!(a.items().len(), 2);
    let references: Vec<_> = a.references().collect();
    assert_eq!(
        references,
        ["crate::b::helper", "serde_json", "serde_json::to_string"]
    );
}
