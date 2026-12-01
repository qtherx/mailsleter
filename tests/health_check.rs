use std::net::TcpListener;

// Spawns our application in the background and returns its bound address (e.g. "http://127.0.0.1:41235")
async fn spawn_app() -> String {
    // Bind to port 0 for random free port assignment by the OS
    let listener = TcpListener::bind("127.0.0.1:0").expect("Failed to bind random port");
    let port = listener.local_addr().unwrap().port();

    // Pass the standard listener to our library's run function
    let server = mailsleter::run(listener).expect("Failed to bind address");

    // Spawn the server on Tokio's background runtime
    tokio::spawn(server);

    format!("http://127.0.0.1:{}", port)
}

#[tokio::test]
async fn health_check_works() {
    // Arrange
    let address = spawn_app().await;
    let client = reqwest::Client::new();

    // Act
    let response = client
        .get(&format!("{}/health_check", &address))
        .send()
        .await
        .expect("Failed to execute request.");

    // Assert
    assert!(response.status().is_success());
    assert_eq!(Some(0), response.content_length());
}
