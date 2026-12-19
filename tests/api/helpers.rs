use argon2::PasswordHasher;
use mailsleter::email_client::EmailClient;
use secrecy::ExposeSecret;

use sqlx::{AssertSqlSafe, Connection, PgConnection, PgPool, postgres::PgConnectOptions};
use std::net::TcpListener;
use std::str::FromStr;
use uuid::Uuid;
use wiremock::MockServer;

use mailsleter::configuration::get_configuration;

pub struct TestApp {
    pub address: String,
    pub db_pool: PgPool,
    pub email_server: MockServer,
    pub port: u16,
    pub test_user: TestUser,
    db_name: String,
    db_url: String,
    server_handle: tokio::task::JoinHandle<Result<(), std::io::Error>>,
}

impl Drop for TestApp {
    fn drop(&mut self) {
        self.server_handle.abort();
        let db_name = self.db_name.clone();
        let db_url = self.db_url.clone();
        std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("Failed to create runtime for test DB cleanup");
            rt.block_on(async move {
                let _ = tokio::time::timeout(std::time::Duration::from_secs(5), async {
                    if let Ok(base_options) = PgConnectOptions::from_str(&db_url)
                        && let Ok(mut conn) =
                            PgConnection::connect_with(&base_options.database("postgres")).await
                    {
                        let _ = sqlx::query(AssertSqlSafe(format!(
                            r#"DROP DATABASE IF EXISTS "{}" WITH (FORCE);"#,
                            db_name
                        )))
                        .execute(&mut conn)
                        .await;
                    }
                })
                .await;
            });
        })
        .join()
        .ok();
    }
}

pub struct TestUser {
    pub user_id: Uuid,
    pub username: String,
    pub password: String,
}

impl TestUser {
    pub fn generate() -> Self {
        Self {
            user_id: Uuid::now_v7(),
            username: Uuid::now_v7().to_string(),
            password: Uuid::now_v7().to_string(),
        }
    }

    async fn store(&self, pool: &PgPool) {
        let argon2 = argon2::Argon2::default();
        let password_hash = argon2
            .hash_password(self.password.as_bytes())
            .expect("Failed to hash the password.")
            .to_string();

        sqlx::query!(
            "INSERT INTO users (user_id, username, password_hash) VALUES ($1, $2, $3)",
            self.user_id,
            self.username,
            password_hash,
        )
        .execute(pool)
        .await
        .expect("Failed to store test user.");
    }
}

pub struct ConfirmationLinks {
    pub html: reqwest::Url,
    pub plain_text: reqwest::Url,
}

async fn configure_database(db_url: &str) -> (PgPool, String) {
    let db_name = Uuid::now_v7().to_string();
    let base_options = PgConnectOptions::from_str(db_url).expect("Invalid database URL");

    // Create isolated database
    let mut maintenance_conn =
        PgConnection::connect_with(&base_options.clone().database("postgres"))
            .await
            .expect("Failed to connect to Postgres");
    sqlx::query(AssertSqlSafe(format!(r#"CREATE DATABASE "{}";"#, db_name)))
        .execute(&mut maintenance_conn)
        .await
        .expect("Failed to create test database");

    // Connect to it and migrate
    let pool = PgPool::connect_with(base_options.database(&db_name))
        .await
        .expect("Failed to connect to test database");
    sqlx::migrate!()
        .run(&pool)
        .await
        .expect("Failed to migrate test database");
    (pool, db_name)
}

pub async fn spawn_app() -> TestApp {
    let config = get_configuration().expect("Failed to read configuration");
    let db_url = config.db.connection_string().expose_secret().to_string();
    let (pool, db_name) = configure_database(&db_url).await;

    let email_server = MockServer::start().await;
    let sender_email = config
        .email_client
        .sender()
        .expect("Invalid sender email address");
    let timeout = config.email_client.timeout();
    let email_client = EmailClient::new(
        email_server.uri(),
        config.email_client.api_key,
        sender_email,
        config.email_client.sandbox_domain,
        timeout,
    );

    let listener = TcpListener::bind("127.0.0.1:0").expect("Failed to bind random port");
    let port = listener.local_addr().unwrap().port();
    let address = format!("http://127.0.0.1:{port}");

    let state = mailsleter::startup::AppState {
        db_pool: pool.clone(),
        email_client,
        base_url: address.clone(),
    };
    let session_layer =
        mailsleter::startup::build_session_layer(config.redis.connection_string().expose_secret())
            .await;
    let server =
        mailsleter::startup::run(listener, state, session_layer).expect("Failed to bind address");
    let server_handle = tokio::spawn(server);

    let test_user = TestUser::generate();
    test_user.store(&pool).await;

    TestApp {
        address,
        db_pool: pool,
        email_server,
        port,
        test_user,
        db_name,
        db_url,
        server_handle,
    }
}

impl TestApp {
    pub async fn post_subscriptions(&self, body: String) -> reqwest::Response {
        reqwest::Client::new()
            .post(format!("{}/subscriptions", self.address))
            .header("Content-Type", "application/x-www-form-urlencoded")
            .body(body)
            .send()
            .await
            .expect("Failed to execute reqwest.")
    }

    pub async fn post_publish_newsletter(&self, body: String) -> reqwest::Response {
        reqwest::Client::new()
            .post(format!("{}/newsletters", self.address))
            .basic_auth(&self.test_user.username, Some(&self.test_user.password))
            .header("Content-Type", "application/json")
            .body(body)
            .send()
            .await
            .expect("Failed to execute reqwest.")
    }

    pub fn get_confirmation_links(&self, email_request: &wiremock::Request) -> ConfirmationLinks {
        let body: std::collections::HashMap<String, String> =
            serde_urlencoded::from_bytes(&email_request.body).unwrap();

        let get_link = |s: &str| {
            let links: Vec<_> = linkify::LinkFinder::new()
                .links(s)
                .filter(|l| *l.kind() == linkify::LinkKind::Url)
                .collect();
            assert_eq!(links.len(), 1);
            let raw_link = links[0].as_str().to_owned();
            let mut confirmation_link = reqwest::Url::parse(&raw_link).unwrap();
            assert_eq!(confirmation_link.host_str().unwrap(), "127.0.0.1");
            confirmation_link.set_port(Some(self.port)).unwrap();
            confirmation_link
        };

        ConfirmationLinks {
            html: get_link(&body["html"]),
            plain_text: get_link(&body["text"]),
        }
    }
}
