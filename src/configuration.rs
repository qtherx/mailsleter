use secrecy::ExposeSecret;
use serde::Deserialize;

#[derive(Deserialize)]
pub struct Settings {
    pub app: AppSettings,
    pub db: DBSettings,
    pub email_client: EmailClientSettings,
}

#[derive(Deserialize)]
pub struct AppSettings {
    pub host: String,
    pub port: u16,
    pub base_url: String,
}

#[derive(Deserialize)]
pub struct DBSettings {
    pub username: String,
    pub password: secrecy::SecretString,
    pub port: u16,
    pub host: String,
    pub db_name: String,
}

#[derive(Deserialize)]
pub struct EmailClientSettings {
    pub base_url: String,
    pub api_key: secrecy::SecretString,
    pub sender_email: String,
    pub sandbox_domain: String,
    pub timeout_ms: u64,
}

impl DBSettings {
    pub fn connection_string(&self) -> secrecy::SecretString {
        secrecy::SecretString::from(format!(
            "postgres://{}:{}@{}:{}/{}",
            self.username,
            self.password.expose_secret(),
            self.host,
            self.port,
            self.db_name
        ))
    }
}

impl EmailClientSettings {
    pub fn sender(&self) -> Result<crate::domain::SubscriberEmail, String> {
        crate::domain::SubscriberEmail::parse(self.sender_email.clone())
    }

    pub fn timeout(&self) -> std::time::Duration {
        std::time::Duration::from_millis(self.timeout_ms)
    }
}

pub fn get_configuration() -> Result<Settings, config::ConfigError> {
    let settings = config::Config::builder()
        .add_source(config::File::with_name("config"))
        .add_source(
            config::Environment::with_prefix("APP")
                .prefix_separator("_")
                .separator("__"),
        )
        .build()?;

    settings.try_deserialize::<Settings>()
}
