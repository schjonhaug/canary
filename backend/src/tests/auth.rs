use crate::auth::{AuthService, authenticate_user};
use crate::config::{AppConfig, NetworkConfig};
use crate::metadata::MetadataDb;
use tempfile::tempdir;

async fn create_test_db() -> (MetadataDb, tempfile::TempDir) {
    let temp_dir = tempdir().unwrap();
    let db_path = temp_dir.path().join("test.db");

    let test_config = AppConfig::new_for_test(
        NetworkConfig::Regtest,
        Some("tcp://127.0.0.1:50001".to_string()),
        "127.0.0.1:3000".to_string(),
        temp_dir.path().to_string_lossy().to_string(),
        None,
        Some("test-jwt-secret".to_string()),
    );

    let db = MetadataDb::new(db_path.to_str().unwrap(), &test_config)
        .await
        .unwrap();
    (db, temp_dir)
}

#[tokio::test]
async fn authenticate_user_rejects_token_without_active_session() {
    let (db, _temp_dir) = create_test_db().await;
    let auth_service = AuthService::new("test-jwt-secret".to_string());
    let user_id = db
        .create_user(
            "test@example.com",
            "hashedpassword",
            Some("Test User"),
            None,
            None,
        )
        .await
        .unwrap();

    let token = auth_service
        .generate_token(&user_id, "test@example.com", false)
        .unwrap();
    let auth_header = format!("Bearer {token}");

    let err = authenticate_user(&db, Some(&auth_header), None, "test-jwt-secret")
        .await
        .unwrap_err();

    assert!(
        err.to_string().contains("Authentication required"),
        "unexpected error: {err}"
    );
}

#[tokio::test]
async fn authenticate_user_rejects_token_after_logout() {
    let (db, _temp_dir) = create_test_db().await;
    let auth_service = AuthService::new("test-jwt-secret".to_string());
    let user_id = db
        .create_user(
            "test@example.com",
            "hashedpassword",
            Some("Test User"),
            None,
            None,
        )
        .await
        .unwrap();

    let token = auth_service
        .generate_token(&user_id, "test@example.com", false)
        .unwrap();
    let token_hash = AuthService::hash_token(&token);
    let expires_at = chrono::Utc::now() + chrono::Duration::days(7);
    let auth_header = format!("Bearer {token}");

    db.create_session(&user_id, &token_hash, expires_at)
        .await
        .unwrap();

    let user = authenticate_user(&db, Some(&auth_header), None, "test-jwt-secret")
        .await
        .unwrap();
    assert_eq!(user.user_id, user_id);

    db.delete_session(&token_hash).await.unwrap();

    let err = authenticate_user(&db, Some(&auth_header), None, "test-jwt-secret")
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("Authentication required"),
        "unexpected error: {err}"
    );
}

#[tokio::test]
async fn authenticate_user_rejects_self_hosted_token_without_active_session() {
    let (db, _temp_dir) = create_test_db().await;
    let auth_service = AuthService::new("test-jwt-secret".to_string());

    let token = auth_service
        .generate_token("foss-user", "admin@local", true)
        .unwrap();
    let auth_header = format!("Bearer {token}");

    let err = authenticate_user(&db, Some(&auth_header), None, "test-jwt-secret")
        .await
        .unwrap_err();

    assert!(
        err.to_string().contains("Authentication required"),
        "unexpected error: {err}"
    );
}

#[tokio::test]
async fn authenticate_user_accepts_self_hosted_token_with_active_session() {
    let (db, _temp_dir) = create_test_db().await;
    let auth_service = AuthService::new("test-jwt-secret".to_string());

    let token = auth_service
        .generate_token("foss-user", "admin@local", true)
        .unwrap();
    db.create_session(
        "foss-user",
        &AuthService::hash_token(&token),
        chrono::Utc::now() + chrono::Duration::days(7),
    )
    .await
    .unwrap();

    let auth_header = format!("Bearer {token}");
    let user = authenticate_user(&db, Some(&auth_header), None, "test-jwt-secret")
        .await
        .unwrap();

    assert_eq!(user.user_id, "foss-user");
    assert!(user.is_admin);
}

#[tokio::test]
async fn authenticate_user_rejects_token_with_expired_session() {
    let (db, _temp_dir) = create_test_db().await;
    let auth_service = AuthService::new("test-jwt-secret".to_string());

    let token = auth_service
        .generate_token("foss-user", "admin@local", true)
        .unwrap();
    db.create_session(
        "foss-user",
        &AuthService::hash_token(&token),
        chrono::Utc::now() - chrono::Duration::minutes(1),
    )
    .await
    .unwrap();

    let auth_header = format!("Bearer {token}");
    let err = authenticate_user(&db, Some(&auth_header), None, "test-jwt-secret")
        .await
        .unwrap_err();

    assert!(
        err.to_string().contains("Authentication required"),
        "unexpected error: {err}"
    );
}

#[test]
fn dummy_password_verification_runs_and_rejects_credentials() {
    assert!(!AuthService::verify_dummy_password("not-the-dummy-password").unwrap());
}

#[test]
fn password_hashing_uses_a_fresh_random_salt() {
    let first_hash = AuthService::hash_password("same-password").unwrap();
    let second_hash = AuthService::hash_password("same-password").unwrap();

    assert_ne!(first_hash, second_hash);
    assert!(AuthService::verify_password("same-password", &first_hash).unwrap());
    assert!(AuthService::verify_password("same-password", &second_hash).unwrap());
}

#[tokio::test]
async fn async_password_helpers_hash_and_verify_on_the_blocking_pool() {
    let hash = AuthService::hash_password_async("same-password")
        .await
        .unwrap();

    assert!(
        AuthService::verify_password_async("same-password", &hash)
            .await
            .unwrap()
    );
    assert!(
        !AuthService::verify_password_async("other-password", &hash)
            .await
            .unwrap()
    );
    assert!(
        !AuthService::verify_dummy_password_async("not-the-dummy-password")
            .await
            .unwrap()
    );
}
