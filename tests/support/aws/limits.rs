//! The time limits that an SDK client keeps to.
#![allow(dead_code, unreachable_pub)]

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use aws_smithy_runtime_api::{
    box_error::BoxError,
    client::{
        interceptors::{Intercept, context::BeforeTransmitInterceptorContextRef},
        runtime_components::RuntimeComponents,
    },
};
use aws_smithy_types::{config_bag::ConfigBag, timeout::TimeoutConfig};

/// What an app may have set for a slow service.
pub fn of_the_app() -> TimeoutConfig {
    TimeoutConfig::builder()
        .connect_timeout(Duration::from_secs(9))
        .operation_attempt_timeout(Duration::from_secs(120))
        .operation_timeout(Duration::from_secs(900))
        .build()
}

/// Notes the limits of every attempt at a request, once it is on its way.
#[derive(Clone, Debug, Default)]
pub struct Limits(Arc<Mutex<Vec<TimeoutConfig>>>);

impl Limits {
    /// How many seconds each attempt could take. The other limits have to be those of the app.
    pub fn attempts(&self) -> Vec<u64> {
        let app = of_the_app();
        let seen = self.0.lock().unwrap();
        let seconds = seen.iter().map(|limits| {
            assert_eq!(limits.connect_timeout(), app.connect_timeout());
            assert_eq!(limits.operation_timeout(), app.operation_timeout());
            limits.operation_attempt_timeout().unwrap().as_secs()
        });
        seconds.collect()
    }
}

impl Intercept for Limits {
    fn name(&self) -> &'static str {
        "limits"
    }

    fn read_before_attempt(
        &self,
        _: &BeforeTransmitInterceptorContextRef<'_>,
        _: &RuntimeComponents,
        config: &mut ConfigBag,
    ) -> Result<(), BoxError> {
        let limits = config.load::<TimeoutConfig>().unwrap();
        self.0.lock().unwrap().push(limits.clone());
        Ok(())
    }
}
