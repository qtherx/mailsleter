use secrecy::ExposeSecret;

use std::net::TcpListener;

use mailsleter::configuration::get_configuration;
use mailsleter::startup::run;
use mailsleter::telemetry::{get_subscriber, init_subscriber};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let config = get_configuration().expect("Failed to read configuration file");
    let subscriber = get_subscriber("mailsleter".into(), "info".into(), std::io::stdout);
    init_subscriber(subscriber);
    let pool = sqlx::PgPool::connect(config.db.connection_string().expose_secret())
        .await
        .expect("Failed to connect to postgres");
    let address = format!("{}:{}", config.app.host, config.app.port);

    let listener = TcpListener::bind(address)?;
    println!(
        "Server running on http://{}:{}",
        config.app.host, config.app.port
    );
    run(listener, pool)?.await?;
    Ok(())
}
