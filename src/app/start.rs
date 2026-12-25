//! How an app gets from its settings to being ready.
//!
//! The order is: check that nothing is missing, connect to every service and ask it once, run the
//! migrations, and then the app's own first steps. `run` then starts the jobs and the server.

use std::mem;

use crate::app::command::Command;
use crate::app::connect::Connected;
use crate::app::{App, health};
use crate::clients::database::DatabaseError;
use crate::clients::{Clients, Planned};
use crate::config::Config;
use crate::runtime::{Shutdown, panic};
use crate::server::middleware::inside_the_standard_layers;
use crate::server::routes::{Routes, Service};
use crate::{Error, Result};

/// What starts a function that runs once, while the app starts or stops: those of
/// `App::provide`, `App::health`, `App::on_start` and `App::on_stop`.
///
/// They are written like handlers, and can ask for every client and for
/// [`State`](crate::State), but not for the parts of a request.
#[derive(Debug, Default)]
pub struct Start(());

/// An app that has run its first steps, and can take requests and jobs.
pub(crate) struct Ready {
    pub clients: Clients,
    pub service: Service,
}

impl App {
    /// Everything up to the first request and the first job. `planned` is what the settings
    /// describe.
    pub(crate) async fn prepare(
        &mut self,
        config: &Config,
        planned: Vec<Planned>,
        shutdown: &Shutdown,
        command: &Command,
    ) -> Result<Ready> {
        let connected = self.connect(config, planned, shutdown, command).await?;
        self.migrate(config).await?;
        for step in &self.on_start {
            let done = step.run(&connected.clients).await;
            done.map_err(|error| error.into_start(&step.what))?;
        }
        self.finish_on(shutdown, &connected.clients);
        self.ready(config, connected, shutdown, command)
    }

    /// Run the migrations that the database does not have yet, and return their names.
    pub(super) async fn migrate(&self, config: &Config) -> Result<Vec<String>> {
        let (Some(migrations), Some(section)) = (&self.migrations, &config.database) else {
            return Ok(Vec::new());
        };
        let applied = migrations.run(section).await;
        applied.map_err(|error| {
            let is_away = matches!(error, DatabaseError::Connect { .. });
            let hint = match is_away && !section.required {
                true => ". The migrations need it, although `database.required` is false",
                false => "",
            };
            Error::start(format!("database: {error}{hint}"))
        })
    }

    /// Run the app's last steps when requests and jobs have ended.
    fn finish_on(&mut self, shutdown: &Shutdown, clients: &Clients) {
        let (steps, clients) = (mem::take(&mut self.on_stop), clients.clone());
        shutdown.on_cleanup("App::on_stop", move || async move {
            for step in steps {
                let error = match panic::catch(step.run(&clients)).await {
                    Ok(Ok(())) => continue,
                    Ok(Err(error)) => error.reason(),
                    Err(message) => format!("it panicked: {message}"),
                };
                tracing::error!(error, "{} failed", step.what);
            }
        });
    }

    /// Hand the clients to the routes, and begin to watch the services.
    fn ready(
        &mut self,
        config: &Config,
        connected: Connected,
        shutdown: &Shutdown,
        command: &Command,
    ) -> Result<Ready> {
        let Connected {
            clients,
            health,
            first,
        } = connected;
        let latest = health::watch(health, first, shutdown);
        let routes = mem::take(&mut self.routes);
        let routes = match command.takes_requests() {
            true => routes,
            false => only_metrics(routes),
        };
        // Also around the metrics alone: a layer may be what keeps strangers away from them.
        let mut layers = mem::take(&mut self.layers);
        // Around the layers of the app, so that none of them can get in its way.
        layers.push(health::layer(latest, shutdown.clone()));
        let layers = inside_the_standard_layers(layers, &config.server);
        let service = routes.build(&clients, &layers)?;
        Ok(Ready { clients, service })
    }
}

/// What a copy that only runs jobs still answers. It counts the jobs that failed in it, and no other
/// copy knows how many there were.
#[cfg(feature = "metrics")]
fn only_metrics(routes: Routes) -> Routes {
    routes.asking_for::<crate::metrics::Metrics>()
}

#[cfg(not(feature = "metrics"))]
fn only_metrics(_: Routes) -> Routes {
    Routes::default()
}

#[cfg(test)]
mod tests {
    use std::any::TypeId;
    use std::sync::{Arc, Mutex};

    use http::Request;

    use super::*;
    use crate::clients::Connected;
    use crate::runtime::ShutdownTimings;
    use crate::server::middleware::Next;
    use crate::server::routes::{Access, Body, Response, Routes, State};

    /// Stands for a client of the settings.
    #[derive(Clone, PartialEq, Debug)]
    struct Bucket(&'static str);

    #[derive(Clone, Default)]
    struct Diary(Arc<Mutex<Vec<&'static str>>>);

    impl Diary {
        fn add(&self, line: &'static str) {
            self.0.lock().unwrap().push(line);
        }
    }

    fn from_settings() -> Vec<Planned> {
        let connect = |name: String| async move {
            Ok::<_, String>(Connected::client(&name, Bucket("settings")))
        };
        vec![Planned::new(
            "storage",
            "",
            [TypeId::of::<Bucket>()],
            connect,
        )]
    }

    async fn prepare(app: App, planned: Vec<Planned>) -> Result<(Ready, Shutdown)> {
        prepare_with(app, &Config::default(), planned).await
    }

    async fn prepare_with(
        mut app: App,
        config: &Config,
        planned: Vec<Planned>,
    ) -> Result<(Ready, Shutdown)> {
        let shutdown = Shutdown::new(ShutdownTimings::default());
        let ready = app.prepare(config, planned, &shutdown, &Command::Everything);
        let ready = ready.await?;
        Ok((ready, shutdown))
    }

    async fn get(ready: &Ready, path: &str) -> (u16, String) {
        let request = Request::get(path).body(Body::default()).unwrap();
        let response = ready.service.handle(request).await;
        let status = response.status().as_u16();
        let body = http_body_util::BodyExt::collect(response.into_body());
        let body = body.await.unwrap().to_bytes();
        (status, String::from_utf8(body.to_vec()).unwrap())
    }

    #[tokio::test]
    async fn own_clients_come_before_the_steps_of_the_start_and_the_stop() {
        let diary = Diary::default();
        let given = diary.clone();
        let app = App::new("notes")
            .provide(move || std::future::ready(Ok(given.clone())))
            .on_start(async |State(diary): State<Diary>| {
                diary.add("first");
                Ok(())
            })
            .on_start(async |State(diary): State<Diary>| {
                diary.add("second");
                Ok(())
            })
            .on_stop(async |State(diary): State<Diary>| {
                diary.add("stop");
                Err(Error::not_found("x"))
            })
            .on_stop(async |State(diary): State<Diary>| {
                diary.add("stop goes on");
                Ok(())
            });
        let (_, shutdown) = prepare(app, vec![]).await.unwrap();
        assert_eq!(*diary.0.lock().unwrap(), ["first", "second"]);
        shutdown.run_cleanup().await;
        assert_eq!(diary.0.lock().unwrap()[2..], ["stop", "stop goes on"]);
    }

    #[tokio::test]
    async fn a_failing_step_stops_the_start() {
        let app = App::new("notes").on_start(async || Err(Error::start("no licence")));
        let error = prepare(app, vec![]).await.err().unwrap();
        assert_eq!(error.to_string(), "no licence");
    }

    /// Its cause is for the person who starts the app, who never sees an answer of the app.
    #[tokio::test]
    async fn a_function_that_fails_at_the_start_is_named_with_its_cause() {
        async fn read_prices() -> Result<Bucket> {
            Err(std::io::Error::other("prices.json is not there"))?
        }
        async fn warm_up() -> Result<()> {
            let cause = std::io::Error::other("postgres://ann:hunter2@db/notes is away");
            Err(Error::from_service("billing", &cause, true))
        }
        async fn sign_in() -> Result<()> {
            let error = Error::new("LICENCE", "The licence has ended").with_status(402);
            Err(error.with_debug_context("since May"))
        }
        let app = || App::new("notes");
        for (app, expected) in [
            (
                app().provide(read_prices),
                "the function that builds `Bucket`, given to `App::provide`, failed: \
                 prices.json is not there",
            ),
            (
                app().on_start(warm_up),
                "`warm_up`, given to `App::on_start`, failed: \
                 billing: postgres://ann:***@db/notes is away",
            ),
            (
                app().on_start(sign_in),
                "`sign_in`, given to `App::on_start`, failed: The licence has ended: since May",
            ),
        ] {
            let error = prepare(app, vec![]).await.err().unwrap();
            assert_eq!(error.to_string(), expected);
        }
    }

    #[tokio::test]
    async fn a_client_of_the_app_takes_the_place_of_the_one_from_the_settings() {
        let refuse = |_| async { Err::<Connected, _>("must not connect") };
        let planned = Planned::new("storage", "", [TypeId::of::<Bucket>()], refuse);
        let app = App::new("notes").provide(async || Ok(Bucket("own")));
        let (ready, _) = prepare(app, vec![planned]).await.unwrap();
        assert_eq!(ready.clients.get::<Bucket>().unwrap(), Bucket("own"));

        let (ready, _) = prepare(App::new("notes"), from_settings()).await.unwrap();
        assert_eq!(ready.clients.get::<Bucket>().unwrap(), Bucket("settings"));
    }

    /// For example a storage that encrypts what it hands to the one of the settings.
    #[tokio::test]
    async fn a_client_of_the_app_can_be_built_from_the_one_whose_place_it_takes() {
        let wrap = async |State(Bucket(inner)): State<Bucket>| match inner {
            "settings" => Ok(Bucket("around it")),
            _ => Err(Error::not_found("the client of the settings")),
        };
        let app = App::new("notes").provide(wrap);
        let (ready, _) = prepare(app, from_settings()).await.unwrap();
        assert_eq!(ready.clients.get::<Bucket>().unwrap(), Bucket("around it"));
    }

    /// A library with other features than the app expects, as in a workspace that is built one
    /// app at a time.
    #[tokio::test]
    async fn a_missing_feature_matters_only_to_an_app_that_needs_the_service() {
        let planned = || {
            let mut planned = from_settings();
            let left_out = planned.remove(0).left_out("add `s3`".into());
            vec![
                left_out,
                Planned::unknown("kafka", "", "add `kafka`".into()),
            ]
        };
        let log = tempfile::NamedTempFile::new().unwrap();
        let to_log = tracing_subscriber::fmt().with_writer(Arc::new(log.reopen().unwrap()));
        let listening = tracing::subscriber::set_default(to_log.with_ansi(false).finish());
        let (ready, _) = prepare(App::new("notes"), planned()).await.unwrap();
        drop(listening);
        assert_eq!(ready.clients.try_get::<Bucket>(), None);
        // Without a word nobody would know why a section does nothing.
        let log = std::fs::read_to_string(log.path()).unwrap();
        for warning in ["add `s3`", "add `kafka`"] {
            let mut lines = log.lines().filter(|line| line.contains(warning));
            assert!(lines.any(|line| line.contains("WARN")), "{log}");
        }

        async fn needs(_: State<Bucket>) -> Result<()> {
            Ok(())
        }
        let app = App::new("notes")
            .routes(Routes::new("/x").get("/", async || "", Access::Public))
            .on_start(needs);
        let error = prepare(app, planned()).await.err().unwrap().to_string();
        // Together with every other mistake.
        assert!(error.contains("add `s3`"), "{error}");
        assert!(error.contains("add `App::server`"), "{error}");
        assert!(!error.contains("add `kafka`"), "{error}");
    }

    #[tokio::test]
    async fn a_layer_that_would_take_the_body_is_reported_with_everything_else() {
        async fn reads(_: String, request: crate::Request, next: Next) -> Response {
            next.run(request).await
        }
        let app = App::new("notes")
            .routes(Routes::new("/x").get("/", async || "", Access::Public))
            .layer(reads);
        let error = prepare(app, vec![]).await.err().unwrap().to_string();
        assert!(error.contains("reads the body"), "{error}");
        assert!(error.contains("add `App::server`"), "{error}");
    }

    /// Whoever closed the address with a layer around the whole app closed it in every copy.
    #[cfg(feature = "metrics")]
    #[tokio::test]
    async fn a_copy_that_only_works_keeps_the_address_of_the_metrics_and_what_protects_it() {
        use http::StatusCode;
        use metrics_exporter_prometheus::PrometheusBuilder;

        use crate::metrics::Metrics;
        use crate::server::adapters::Plain;
        use crate::server::middleware::metrics_routes;
        use crate::server::routes::IntoResponse;

        async fn only_from_inside(request: crate::Request, next: Next) -> Response {
            match request.headers().contains_key("from-inside") {
                true => next.run(request).await,
                false => StatusCode::FORBIDDEN.into_response(),
            }
        }
        let handle = PrometheusBuilder::new().build_recorder().handle();
        let metrics = Metrics::from_handle(handle).unwrap();
        let mut app = App::new("notes")
            .server(Plain)
            .provide(move || std::future::ready(Ok(metrics.clone())))
            .routes(Routes::new("/x").get("/", async || "", Access::Public))
            .routes(metrics_routes(Access::Public))
            .layer(only_from_inside);
        let (config, shutdown) = (Config::default(), Shutdown::new(ShutdownTimings::default()));
        let ready = app.prepare(&config, vec![], &shutdown, &Command::Work);
        let ready = ready.await.unwrap();
        assert_eq!(get(&ready, "/metrics").await.0, 403);
        assert_eq!(get(&ready, "/health").await.0, 200);
        let from_inside = async |path: &str| {
            let request = Request::get(path).header("from-inside", "yes");
            let response = ready.service.handle(request.body(Body::default()).unwrap());
            response.await.status()
        };
        assert_eq!(from_inside("/metrics").await, 200);
        assert_eq!(from_inside("/x").await, 404);
    }

    #[tokio::test]
    async fn what_a_step_or_a_check_asks_for_is_checked_before_anything_connects() {
        async fn warm_up(_: State<Bucket>) -> Result<()> {
            Ok(())
        }
        async fn answers(_: State<Diary>) -> Result<()> {
            Ok(())
        }
        let app = App::new("notes")
            .on_start(warm_up)
            .health("diary", answers)
            .routes(Routes::new("/health").get("/", async || "mine", Access::Public));
        let error = prepare(app, vec![]).await.err().unwrap().to_string();
        assert!(
            error.contains("`warm_up`, given to `App::on_start`, asks for `State<Bucket>`"),
            "{error}"
        );
        assert!(
            error.contains("`answers`, given to `App::health`, asks for `State<Diary>`"),
            "{error}"
        );
        assert!(
            error.contains("route GET /health: dayzero answers"),
            "{error}"
        );
    }

    #[tokio::test]
    async fn the_health_addresses_answer_whatever_the_layers_of_the_app_do() {
        async fn closed(_: crate::Request, _: Next) -> Response {
            http::Response::builder()
                .status(429)
                .body(Body::default())
                .unwrap()
        }
        let app = App::new("notes")
            .health("billing", async || Err(Error::start("secret reason")))
            .layer(closed);
        let (ready, shutdown) = prepare(app, vec![]).await.unwrap();
        assert_eq!(get(&ready, "/notes").await.0, 429);
        let (status, body) = get(&ready, "/health").await;
        assert_eq!(
            (status, body.as_str()),
            (200, r#"{"services":{"billing":"failing"},"status":"ok"}"#)
        );
        // Every copy lacks the same service, so taking this one out would help nobody.
        assert_eq!(get(&ready, "/health/ready").await.0, 200);
        shutdown.trigger();
        assert!(
            get(&ready, "/health/ready")
                .await
                .1
                .contains("shutting_down")
        );
    }
}
