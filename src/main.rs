use std::net::TcpListener;

use mailsleter::run;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let listener = TcpListener::bind("127.0.0.1:8080")?;
    println!("Server running on http://127.0.0.1:8080");
    run(listener)?.await?;
    Ok(())
}
