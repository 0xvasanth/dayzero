//! What the parts of an app ask for, and so what has to be connected.

use std::any::TypeId;

use crate::app::App;
use crate::app::parts::Provided;
use crate::clients::{Planned, Unasked};
use crate::server::routes::Needs;

impl App {
    /// Everybody who asks for something, apart from the function of `App::caller` and the app's
    /// own clients, which have rules of their own.
    pub(super) fn askers(&self) -> Vec<(String, Needs)> {
        let mut askers = self.routes.needs();
        askers.extend(self.jobs.needs());
        let layers = self.layers.iter().enumerate();
        askers.extend(layers.map(|(at, layer)| (layer.label(at), layer.needs().clone())));
        let server = self.server.iter();
        askers.extend(server.map(|server| {
            let who = format!("the routes written in {}", server.name);
            (who, server.needs.clone())
        }));
        let checks = self.health.iter().map(|(_, step)| step);
        let steps = checks.chain(&self.on_start).chain(&self.on_stop);
        askers.extend(steps.map(|step| (step.what.clone(), step.needs.clone())));
        askers
    }

    /// Whether to connect a client of the settings. A section turns its client on, so most are
    /// connected even if nothing asks for them. Nobody connects to a service that the app
    /// replaces. `planned` is all that the settings describe.
    pub(super) fn uses(&self, client: &Planned, planned: &[Planned]) -> bool {
        if self.asks_for(client) {
            return true;
        }
        let same_section =
            |other: &&Planned| (other.section, &other.name) == (client.section, &client.name);
        let mut others = planned.iter().filter(same_section);
        let is_replaced = others
            .clone()
            .any(|other| self.replaced_by(other).is_some());
        client.left_out.is_none()
            && !is_replaced
            && match client.unasked {
                Unasked::Connect => true,
                Unasked::ConnectIfAlone => !others.any(|other| self.asks_for(other)),
                Unasked::LeaveOut => false,
            }
    }

    /// Whether the app opens the client that `section` sets up under `name`.
    pub(super) fn opens(&self, planned: &[Planned], section: &str, name: &str) -> bool {
        let mut found = planned
            .iter()
            .filter(|one| (one.section, &*one.name) == (section, name));
        found.any(|one| self.uses(one, planned))
    }

    /// The client of the app's own that takes the place of this one.
    pub(super) fn replaced_by(&self, client: &Planned) -> Option<&Provided> {
        let provided = |kind| self.provided.iter().find(|own| own.kind == kind);
        if client.name.is_empty() {
            return client.kinds.first().and_then(|kind| provided(*kind));
        }
        // The type of one with a name, such as `Storage<Avatars>`, is known from who asks for it.
        let askers = self.askers();
        let askers = askers.iter().map(|(_, needs)| needs);
        let caller = self.caller.iter().map(|caller| &*caller.needs);
        let own = self.provided.iter().map(|own| &own.needs);
        let mut asked = askers
            .chain(caller)
            .chain(own)
            .flat_map(|needs| &needs.list);
        asked.find_map(|need| {
            let is_it = need.name == client.name && client.kinds.contains(&need.kind);
            is_it.then(|| provided(need.own)).flatten()
        })
    }

    /// Whether something in the app asks for this client.
    fn asks_for(&self, client: &Planned) -> bool {
        let wants = |needs: &Needs, instead: &[Provided]| {
            let stand_ins = needs.stand_ins.iter().map(|stand_in| &stand_in.need);
            let asked = needs.list.iter().chain(stand_ins).chain(&needs.if_there);
            asked.into_iter().any(|need| {
                need.name == client.name
                    && client.kinds.contains(&need.kind)
                    && !instead.iter().any(|own| own.kind == need.own)
            })
        };
        let askers = self.askers();
        let mut askers = askers.iter().map(|(_, needs)| needs);
        let mut caller = self.caller.iter().map(|caller| &*caller.needs);
        // Each of the app's own clients can be built from those before it. So one of them can
        // take the place of a client of the settings, and be built from it.
        let mut own = self.provided.iter().enumerate();
        askers.any(|needs| wants(needs, &self.provided))
            || caller.any(|needs| wants(needs, &self.provided))
            || own.any(|(at, own)| wants(&own.needs, &self.provided[..at]))
    }

    pub(super) fn provides(&self, kind: TypeId) -> bool {
        self.provided.iter().any(|own| own.kind == kind)
    }
}

#[cfg(all(test, feature = "seaorm", feature = "toasty", feature = "postgres"))]
mod tests {
    use sea_orm::DbConn;
    use sea_orm_migration::{MigrationTrait, MigratorTrait};
    use toasty::Db;

    use super::*;
    use crate::Named;
    use crate::clients::Name;
    use crate::config::{Config, DatabaseConfig};
    use crate::server::routes::{Access, Routes};

    struct NoMigrations;

    impl MigratorTrait for NoMigrations {
        fn migrations() -> Vec<Box<dyn MigrationTrait>> {
            Vec::new()
        }
    }

    struct Reports;

    impl Name for Reports {
        const NAME: &'static str = "reports";
    }

    /// The databases that the app opens, of a main one and one that is called `reports`.
    fn opens(app: &App) -> Vec<(String, &'static str)> {
        let mut main = DatabaseConfig::new("postgres://db/notes");
        let reports = DatabaseConfig::new("postgres://db/reports");
        main.named.insert("reports".into(), reports);
        let config = Config {
            database: Some(main),
            ..Config::default()
        };
        let planned = app.plan(&config);
        let used = planned.iter().filter(|one| app.uses(one, &planned));
        used.filter(|one| one.section == "database")
            .map(|one| match one.kinds[0] == TypeId::of::<DbConn>() {
                true => (one.label(), "SeaORM"),
                false => (one.label(), "Toasty"),
            })
            .collect()
    }

    fn app() -> App {
        App::new("notes")
    }

    #[test]
    fn a_database_is_opened_with_the_orm_that_the_app_uses_and_never_with_both() {
        let both = |orm| [("database", orm), ("database.named.reports", orm)];
        let is = |app: App, expected: &[(&str, &str)]| {
            let opened = opens(&app);
            let opened: Vec<_> = opened.iter().map(|(at, orm)| (at.as_str(), *orm)).collect();
            assert_eq!(opened, expected);
        };
        // Nothing says which of the two.
        is(app(), &[]);
        // Nothing asks for a connection, but the section is there and the ORM is known.
        is(app().migrations(NoMigrations), &both("SeaORM"));
        is(
            app().models(toasty::schema::ModelSet::new()),
            &both("Toasty"),
        );

        let asks = Routes::new("/x").get("/", async |_: Db| "", Access::Public);
        let mixed = app().migrations(NoMigrations).routes(asks);
        let expected = [("database", "Toasty"), ("database.named.reports", "SeaORM")];
        is(mixed, &expected);

        let asks = async |_: Named<Reports, DbConn>| "";
        let asks = Routes::new("/x").get("/", asks, Access::Public);
        is(app().routes(asks), &[("database.named.reports", "SeaORM")]);
    }

    #[test]
    fn a_database_that_the_app_opens_itself_is_not_opened_again() {
        let own = async || Ok(DbConn::default());
        let app = app().migrations(NoMigrations).provide(own);
        let expected = [("database.named.reports".to_owned(), "SeaORM")];
        assert_eq!(opens(&app), expected);

        let own = async || Ok(Named::<Reports, _>::new(DbConn::default()));
        let asks = async |_: Named<Reports, DbConn>| "";
        let asks = Routes::new("/x").get("/", asks, Access::Public);
        assert!(opens(&app.provide(own).routes(asks)).is_empty());
    }
}
