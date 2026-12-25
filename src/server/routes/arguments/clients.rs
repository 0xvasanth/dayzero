//! The clients that a route, a job or a function at start can ask for by their type.
//!
//! This is the one list of them. A client needs one line in it, with the section of the
//! settings that sets it up, such as `Redis: "redis"`. It can then also be asked for as
//! `Named<Name, Redis>`.

use crate::Result;
use crate::clients::{Clients, Name, Named};
use crate::server::routes::{Argument, Needs};

/// A client that a section of the settings sets up.
#[diagnostic::on_unimplemented(
    message = "`{Self}` is not a client that can have a name",
    note = "`Named<N, C>` works for clients that a section of the settings sets up"
)]
pub trait HasSection: Clone + Send + Sync + 'static {
    /// The name of the section, such as `redis`.
    const SECTION: &'static str;
}

macro_rules! clients {
    ($($(#[$meta:meta])* $client:ty: $section:literal,)*) => {$(
        $(#[$meta])*
        impl HasSection for $client {
            const SECTION: &'static str = $section;
        }

        $(#[$meta])*
        impl<S: Send> Argument<S> for $client {
            fn needs(needs: &mut Needs) {
                needs.client::<Self>($section);
            }

            async fn take(_: &mut S, clients: &Clients) -> Result<Self> {
                clients.get()
            }
        }
    )*};
}

#[cfg(feature = "clickhouse")]
use crate::clients::analytics::clickhouse::ClickHouse;
#[cfg(feature = "redis")]
use crate::clients::cache::Cache;
use crate::clients::cdn::Cdn;
#[cfg(feature = "cloudfront")]
use crate::clients::cdn::CloudFront;
#[cfg(feature = "gcp-cdn")]
use crate::clients::cdn::GcpCdn;
#[cfg(feature = "seaorm")]
use crate::clients::database::seaorm::DbConn;
#[cfg(feature = "toasty")]
use crate::clients::database::toasty::Db;
use crate::clients::email::Email;
#[cfg(feature = "ses")]
use crate::clients::email::Ses;
#[cfg(feature = "aws-kms")]
use crate::clients::encryption::AwsKms;
use crate::clients::encryption::Encryption;
#[cfg(feature = "gcp-kms")]
use crate::clients::encryption::GcpKms;
#[cfg(feature = "kafka")]
use crate::clients::events::kafka::KafkaProducer;
#[cfg(feature = "http")]
use crate::clients::http::Http;
#[cfg(feature = "gcp")]
use crate::clients::providers::gcp::Gcp;
#[cfg(feature = "redis")]
use crate::clients::providers::redis::Redis;
use crate::clients::queue::Queue;
#[cfg(feature = "s3")]
use crate::clients::storage::S3;
use crate::clients::storage::Storage;
#[cfg(feature = "gcs")]
use crate::clients::storage::gcs::Gcs;

clients! {
    #[cfg(feature = "aws-kms")]
    AwsKms: "encryption",
    #[cfg(feature = "redis")]
    Cache: "cache",
    Cdn: "cdn",
    #[cfg(feature = "clickhouse")]
    ClickHouse: "clickhouse",
    #[cfg(feature = "cloudfront")]
    CloudFront: "cdn",
    #[cfg(feature = "toasty")]
    Db: "database",
    #[cfg(feature = "seaorm")]
    DbConn: "database",
    Email: "email",
    Encryption: "encryption",
    #[cfg(feature = "gcp")]
    Gcp: "gcp",
    #[cfg(feature = "gcp-cdn")]
    GcpCdn: "cdn",
    #[cfg(feature = "gcp-kms")]
    GcpKms: "encryption",
    #[cfg(feature = "gcs")]
    Gcs: "storage",
    #[cfg(feature = "http")]
    Http: "http",
    #[cfg(feature = "kafka")]
    KafkaProducer: "kafka",
    Queue: "queue",
    #[cfg(feature = "redis")]
    Redis: "redis",
    #[cfg(feature = "s3")]
    S3: "storage",
    #[cfg(feature = "ses")]
    Ses: "email",
}

/// One of several clients of a kind, such as `Named<Reports, DbConn>`.
impl<S: Send, N: Name, C: HasSection> Argument<S> for Named<N, C> {
    fn needs(needs: &mut Needs) {
        needs.wrapped::<Self, C>(C::SECTION, N::NAME);
    }

    async fn take(_: &mut S, clients: &Clients) -> Result<Self> {
        clients.wrapped(N::NAME, Named::new)
    }
}

/// `Storage`, or one with a name, such as `Storage<Avatars>`.
impl<S: Send, N: Name> Argument<S> for Storage<N> {
    fn needs(needs: &mut Needs) {
        needs.wrapped::<Self, Storage>("storage", N::NAME);
    }

    async fn take(_: &mut S, clients: &Clients) -> Result<Self> {
        clients.wrapped(N::NAME, Storage::named)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Start;
    use crate::server::routes::Need;

    /// Stands for a client like a database connection, whose type has no room for a name.
    #[derive(Clone)]
    struct Pool(&'static str);

    clients! {
        Pool: "database",
    }

    struct Reports;

    impl Name for Reports {
        const NAME: &'static str = "reports";
    }

    fn need<A: Argument<Start>>() -> Need {
        let mut needs = Needs::default();
        A::needs(&mut needs);
        needs.list.remove(0)
    }

    fn found<A: Argument<Start>>(clients: &Clients) -> bool {
        let need = need::<A>();
        clients.has(need.own, need.kind, need.name)
    }

    #[test]
    fn each_kind_says_which_section_and_name_it_needs() {
        let needs = |need: Need| (need.what, need.section.unwrap(), need.name);
        assert_eq!(needs(need::<Pool>()), ("Pool".into(), "database", ""));
        let named = needs(need::<Named<Reports, Pool>>());
        assert_eq!(named, ("Pool".into(), "database", "reports"));
        assert_eq!(needs(need::<Storage>()), ("Storage".into(), "storage", ""));
        let named = needs(need::<Storage<Reports>>());
        assert_eq!(named, ("Storage".into(), "storage", "reports"));
    }

    #[tokio::test]
    async fn a_name_leads_to_its_own_client() {
        let mut clients = Clients::default();
        let start = &mut Start::default();
        clients.insert(Pool("main"));
        clients.insert(Storage::temporary());
        assert!(!found::<Named<Reports, Pool>>(&clients));
        assert!(!found::<Storage<Reports>>(&clients));

        // As the settings put them there.
        clients.insert_named("reports", Pool("reports"));
        let reports = Storage::temporary();
        reports.put("which", "reports").await.unwrap();
        clients.insert_named("reports", reports);
        assert_eq!(Pool::take(start, &clients).await.unwrap().0, "main");
        let named = Named::<Reports, Pool>::take(start, &clients).await;
        assert_eq!(named.unwrap().0, "reports");
        let files = Storage::<Reports>::take(start, &clients).await.unwrap();
        assert_eq!(files.get("which", 10).await.unwrap(), "reports");

        // As the app adds them itself, which counts more.
        clients.insert(Named::<Reports, _>::new(Pool("own")));
        assert!(found::<Named<Reports, Pool>>(&clients));
        let named = Named::<Reports, Pool>::take(start, &clients).await;
        assert_eq!(named.unwrap().0, "own");
    }
}
