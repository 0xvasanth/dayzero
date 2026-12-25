//! The databases that the settings describe, for the ORM that the app uses.

use crate::clients::database::{DatabaseError, Orm};
use crate::clients::{Planned, Unasked, with_named};
use crate::config::{Config, DatabaseConfig};

/// What only the app knows about its database.
#[derive(Clone, Default)]
pub struct Models {
    /// The app's own models. Toasty has to know all of them before it opens a database.
    #[cfg(feature = "toasty")]
    toasty: Option<::toasty::schema::ModelSet>,
}

#[cfg(feature = "toasty")]
impl From<::toasty::schema::ModelSet> for Models {
    fn from(models: ::toasty::schema::ModelSet) -> Self {
        Self {
            toasty: Some(models),
        }
    }
}

impl Models {
    fn are_for_toasty(&self) -> bool {
        #[cfg(feature = "toasty")]
        return self.toasty.is_some();
        #[cfg(not(feature = "toasty"))]
        return false;
    }
}

/// Every database in the settings, once for each ORM that is built in. The app opens only what
/// it uses, so it never opens a second pool for an ORM that nobody asked for.
///
/// `migrations` is the ORM that the app's migrations are written for.
pub(crate) fn plan(config: &Config, models: &Models, migrations: Option<Orm>) -> Vec<Planned> {
    let Some(main) = &config.database else {
        return Vec::new();
    };
    let usual = usual_orm(models, migrations);
    with_named(main, &main.named)
        .flat_map(|(name, section)| for_each_orm(name, section, models, usual))
        .collect()
}

#[allow(unused_variables, reason = "without an ORM there is nothing to open")]
fn for_each_orm(
    name: &str,
    section: &DatabaseConfig,
    models: &Models,
    usual: Option<Orm>,
) -> Vec<Planned> {
    let planned: Vec<(Orm, Planned)> = Vec::from([
        #[cfg(feature = "seaorm")]
        (Orm::SeaOrm, super::seaorm::plan(name, section.clone())),
        #[cfg(feature = "toasty")]
        (
            Orm::Toasty,
            super::toasty::plan(name, section.clone(), models.toasty.clone()),
        ),
    ]);
    if planned.is_empty() {
        let reason = "the settings have a section `database`, but dayzero was built without an \
                      ORM: add the feature `seaorm` or `toasty`";
        return vec![Planned::unknown("database", name, reason.to_owned())];
    }
    let planned = planned.into_iter().map(|(orm, planned)| {
        let planned = match usual == Some(orm) {
            true => planned.unasked(Unasked::ConnectIfAlone),
            false => planned,
        };
        match cfg!(feature = "postgres") {
            true => planned,
            false => planned.left_out(DatabaseError::MissingFeature("postgres").to_string()),
        }
    });
    planned.collect()
}

/// The ORM to open a database with that no route or job asks for: that of the migrations, or the
/// only one there is. Toasty cannot open one without knowing the models.
fn usual_orm(models: &Models, migrations: Option<Orm>) -> Option<Orm> {
    let is_known = models.are_for_toasty();
    let only_one = match (cfg!(feature = "seaorm"), cfg!(feature = "toasty")) {
        (true, false) => Some(Orm::SeaOrm),
        _ => is_known.then_some(Orm::Toasty),
    };
    let usual = migrations.or(only_one);
    usual.filter(|orm| *orm != Orm::Toasty || is_known)
}
