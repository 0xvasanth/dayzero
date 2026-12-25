//! The client that a handler asks for, whichever provider the settings name.

use std::any::Any;
use std::sync::Arc;

use crate::clients::cdn::{CdnError, CdnProvider, path};
use crate::config::{CdnConfig, CdnKind, Config};
use crate::runtime::HealthCheck;

/// Drops files from the caches near the users. Clones share one connection.
#[derive(Clone)]
pub struct Cdn {
    provider: Arc<dyn CdnProvider>,
}

impl Cdn {
    /// Use a provider of your own.
    pub fn new(provider: impl CdnProvider) -> Self {
        Self {
            provider: Arc::new(provider),
        }
    }

    /// Connect to the provider that the settings name. Nothing is sent.
    #[allow(unused_variables)] // Without a provider's feature, nothing reads the shared sections.
    pub async fn connect(section: &CdnConfig, config: &Config) -> Result<Self, CdnError> {
        match section.provider {
            #[cfg(feature = "cloudfront")]
            CdnKind::CloudFront => {
                let cdn = crate::clients::cdn::CloudFront::connect(section, config).await?;
                Ok(Self::new(cdn))
            }
            #[cfg(not(feature = "cloudfront"))]
            CdnKind::CloudFront => Err(missing_feature("cloudfront")),
            #[cfg(feature = "gcp-cdn")]
            CdnKind::GcpCdn => {
                let cdn = crate::clients::cdn::GcpCdn::connect(section, config).await?;
                Ok(Self::new(cdn))
            }
            #[cfg(not(feature = "gcp-cdn"))]
            CdnKind::GcpCdn => Err(missing_feature("gcp-cdn")),
        }
    }

    /// Start dropping the copies of these paths, so that the next request gets the new
    /// content. The caches need a minute or two after this returns.
    ///
    /// A path starts with `/` and is percent-encoded. It names one file, or everything below
    /// a folder with `/*` at its end. If one path is unusable, nothing is sent. CloudFront
    /// keeps copies of one file for different queries, and only its folder covers them all.
    ///
    /// Providers limit how many paths they work on, so prefer one folder to many files, or put
    /// a version into the names of files. After an error some of the paths may have been
    /// started, and calling again with all of them does no harm.
    pub async fn forget<P: AsRef<str>>(&self, paths: &[P]) -> Result<(), CdnError> {
        let paths: Vec<_> = paths.iter().map(AsRef::as_ref).collect();
        if paths.is_empty() {
            return Err(CdnError::InvalidInput("there are no paths".into()));
        }
        for path in &paths {
            path::check(path)?;
        }
        self.provider.forget(&paths).await
    }

    /// The provider itself, if it is a `P`, for what only that one can do.
    pub fn provider<P: CdnProvider>(&self) -> Option<&P> {
        let provider: &dyn Any = &*self.provider;
        provider.downcast_ref()
    }

    /// The check for the health address, named `cdn`: is the site there?
    ///
    /// AWS needs the permission `cloudfront:GetDistribution` for this and Google
    /// `compute.urlMaps.get`.
    pub fn health(&self) -> HealthCheck {
        let provider = Arc::clone(&self.provider);
        HealthCheck::new("cdn", move || {
            let provider = Arc::clone(&provider);
            async move { provider.ping().await }
        })
    }
}

#[cfg(any(not(feature = "cloudfront"), not(feature = "gcp-cdn")))]
fn missing_feature(feature: &str) -> CdnError {
    CdnError::InvalidConfig(crate::clients::missing_feature("cdn", feature))
}
