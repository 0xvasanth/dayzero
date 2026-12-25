//! The databases of one test.

use crate::Result;
use crate::app::App;
#[cfg(any(feature = "seaorm", feature = "toasty"))]
use crate::clients::database::{DatabaseError, ScratchDatabase};
use crate::config::Config;
#[cfg(any(feature = "seaorm", feature = "toasty"))]
use crate::testing::new_database::create;

/// A new, empty database for each one in the settings, except those the test replaces. They are deleted when this is dropped.
#[derive(Default)]
pub(super) struct Databases {
    #[cfg(any(feature = "seaorm", feature = "toasty"))]
    _list: Vec<ScratchDatabase>,
}

#[cfg(any(feature = "seaorm", feature = "toasty"))]
impl Databases {
    /// Create them, and let `config` lead to them. Sections that lead to one database also share
    /// the new one, with the login of the first.
    pub(super) async fn create(app: &App, config: &mut Config) -> Result<Self> {
        let planned = app.plan(config);
        if !app.opens_a_database(&planned) {
            return Ok(Self::default());
        }
        let mut list = Vec::<ScratchDatabase>::new();
        let Some(main) = &mut config.database else {
            return Ok(Self::default());
        };
        let mut named = std::mem::take(&mut main.named);
        let others = named
            .iter_mut()
            .map(|(name, section)| (name.as_str(), section));
        for (name, section) in std::iter::once(("", &mut *main)).chain(others) {
            if app.is_handed_over(&planned, name) {
                continue;
            }
            let known = list.iter().position(|known| known.replaces(section));
            let at = match known {
                Some(at) => at,
                None => {
                    let created = create(section).await;
                    list.push(created.map_err(|error| cannot_create(&error))?);
                    list.len() - 1
                }
            };
            section.url = list[at].config().url;
        }
        main.named = named;
        Ok(Self { _list: list })
    }
}

#[cfg(not(any(feature = "seaorm", feature = "toasty")))]
impl Databases {
    pub(super) async fn create(_: &App, _: &mut Config) -> Result<Self> {
        Ok(Self::default())
    }
}

#[cfg(any(feature = "seaorm", feature = "toasty"))]
fn cannot_create(error: &DatabaseError) -> crate::Error {
    crate::Error::start(match error {
        DatabaseError::Statement(_) => format!(
            "{error}. Each test gets a database of its own, so the user in `database.url` needs \
             the right to create one: `ALTER USER name CREATEDB`"
        ),
        _ => format!("database: {error}"),
    })
}
