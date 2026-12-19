use mailsleter::email_client::EmailClient;
use secrecy::ExposeSecret;

use std::net::TcpListener;

use mailsleter::AppState;
use mailsleter::configuration::get_configuration;
use mailsleter::issue_delivery_worker::run_worker_until_stopped;
use mailsleter::startup::run;
use mailsleter::telemetry::{get_logger, init_logger};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let config = get_configuration().expect("Failed to read configuration file");
    let subscriber = get_logger("mailsleter".into(), "info".into(), std::io::stdout);
    init_logger(subscriber);

    let pool = sqlx::PgPool::connect(config.db.connection_string().expose_secret())
        .await
        .expect("Failed to connect to postgres");

    let email_sender = config
        .email_client
        .sender()
        .expect("Invalid sender email address");
    let email_timeout = config.email_client.timeout();

    let state = AppState {
        base_url: config.app.base_url,
        db_pool: pool,
        redis_conn_str: config.redis.connection_string(),
        email_client: EmailClient::new(
            config.email_client.base_url,
            config.email_client.api_key,
            email_sender,
            config.email_client.sandbox_domain,
            email_timeout,
        ),
    };

    let worker_pool = state.db_pool.clone();
    let worker_email_client = state.email_client.clone();
    tokio::spawn(async move { run_worker_until_stopped(worker_pool, worker_email_client).await });

    let address = format!("{}:{}", config.app.host, config.app.port);
    let listener = TcpListener::bind(address)?;
    println!(
        "Server running on http://{}:{}",
        config.app.host, config.app.port
    );

    run(listener, state)?.await?;
    Ok(())
}
