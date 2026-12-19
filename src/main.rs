use mailsleter::email_client::EmailClient;
use secrecy::ExposeSecret;

use std::net::TcpListener;

use mailsleter::configuration::get_configuration;
use mailsleter::startup::{AppState, build_session_layer, run};
use mailsleter::telemetry::{get_subscriber, init_subscriber};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let config = get_configuration().expect("Failed to read configuration file");
    let subscriber = get_subscriber("mailsleter".into(), "info".into(), std::io::stdout);
    init_subscriber(subscriber);

    let pool = sqlx::PgPool::connect(config.db.connection_string().expose_secret())
        .await
        .expect("Failed to connect to postgres");

    let sender_email = config
        .email_client
        .sender()
        .expect("Invalid sender email address");
    let timeout = config.email_client.timeout();
    let state = AppState {
        base_url: config.app.base_url,
        db_pool: pool,
        email_client: EmailClient::new(
            config.email_client.base_url,
            config.email_client.api_key,
            sender_email,
            config.email_client.sandbox_domain,
            timeout,
        ),
    };

    let address = format!("{}:{}", config.app.host, config.app.port);
    let listener = TcpListener::bind(address)?;
    println!(
        "Server running on http://{}:{}",
        config.app.host, config.app.port
    );
    let session_layer = build_session_layer(config.redis.connection_string().expose_secret()).await;
    run(listener, state, session_layer)?.await?;
    Ok(())
}
