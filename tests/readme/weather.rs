//! `src/weather.rs` of the README: a client of the app's own.

use dayzero::{http::Http, prelude::*};
use serde::Deserialize;

/// The section `weather` of the settings.
#[derive(Clone, Deserialize)]
pub struct WeatherSettings {
    url: String,
    api_key: String,
}

#[derive(Clone)]
pub struct Weather {
    http: Http,
    settings: WeatherSettings,
}

impl Weather {
    /// Runs at start, and asks for what it needs like a handler does.
    pub async fn connect(http: Http, State(settings): State<WeatherSettings>) -> Result<Self> {
        Ok(Self { http, settings })
    }

    pub async fn in_city(&self, city: &str) -> Result<String> {
        let request = self.http.get(&self.settings.url).query(&[("city", city)]);
        let answer = request.bearer_auth(&self.settings.api_key).send().await?;
        Ok(answer.error_for_status()?.text().await?)
    }
}

pub fn add_to(app: App) -> App {
    app.settings::<WeatherSettings>("weather")
        .provide(Weather::connect)
        .routes(Routes::new("/weather").get("/{city}", show, Access::Public))
}

async fn show(State(weather): State<Weather>, Path(city): Path<String>) -> Result<String> {
    weather.in_city(&city).await
}
