use std::net::TcpListener;

use mailsleter::configuration::get_configuration;
use mailsleter::startup::run;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let config = get_configuration().expect("Failed to read configuration file");
    let pool = sqlx::PgPool::connect(&config.db.url)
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
