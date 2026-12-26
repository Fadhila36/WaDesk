use wadesk::security::token::TokenManager;

#[test]
fn test_token_generation_entropy() {
    let token1 = TokenManager::generate_token();
    let token2 = TokenManager::generate_token();

    assert_eq!(
        token1.len(),
        48,
        "Token must be 48 hex characters (24 bytes)"
    );
    assert_eq!(token2.len(), 48);
    assert_ne!(
        token1, token2,
        "Subsequent tokens must be cryptographically unique"
    );
}

#[test]
fn test_constant_time_verification() {
    let token = "4568ca030bfaf29c780531d238a03b346fb021733fd07743";
    let valid_bearer = "Bearer 4568ca030bfaf29c780531d238a03b346fb021733fd07743";
    let invalid_bearer = "Bearer 4568ca030bfaf29c780531d238a03b346fb021733fd07744";
    let invalid_format = "Token 4568ca030bfaf29c780531d238a03b346fb021733fd07743";

    assert!(TokenManager::verify_bearer(token, valid_bearer));
    assert!(!TokenManager::verify_bearer(token, invalid_bearer));
    assert!(!TokenManager::verify_bearer(token, invalid_format));
    assert!(!TokenManager::verify_bearer(token, ""));
}

#[test]
fn test_token_persistence() {
    let temp_dir = std::env::temp_dir().join(format!("wadesk_test_{}", std::process::id()));
    let _ = std::fs::create_dir_all(&temp_dir);
    let token_path = temp_dir.join("mcp-token");

    let t1 =
        TokenManager::get_or_create_token(&token_path).expect("first read/create must succeed");
    assert_eq!(t1.len(), 48);

    let t2 = TokenManager::get_or_create_token(&token_path).expect("second read must succeed");
    assert_eq!(t1, t2, "Token must be persistent across reads");

    let _ = std::fs::remove_dir_all(&temp_dir);
}

#[cfg(windows)]
#[test]
fn test_dpapi_encryption() {
    let plain = b"Secret data for testing DPAPI encryption";
    let encrypted = TokenManager::dpapi_encrypt(plain).expect("DPAPI encrypt should succeed");
    assert_ne!(
        encrypted, plain,
        "Encrypted data must differ from plaintext"
    );

    let decrypted = TokenManager::dpapi_decrypt(&encrypted).expect("DPAPI decrypt should succeed");
    assert_eq!(
        decrypted, plain,
        "Decrypted data must match original plaintext"
    );
}

#[test]
fn webhook_secret_is_persistent_and_never_the_mcp_token() {
    let dir = std::env::temp_dir().join(format!("wadesk_hook_{:016x}", rand::random::<u64>()));
    let token_path = dir.join("mcp-token");
    let secret_path = dir.join("webhook-secret");
    let token = TokenManager::get_or_create_token(&token_path).unwrap();

    let secret = TokenManager::get_or_create_webhook_secret(&secret_path, &token).unwrap();
    assert_eq!(secret.len(), 64);
    assert_ne!(secret, token);
    let again = TokenManager::get_or_create_webhook_secret(&secret_path, &token).unwrap();
    assert_eq!(secret, again);
    #[cfg(windows)]
    assert_ne!(std::fs::read(&secret_path).unwrap(), secret.as_bytes());

    // A copied token file must not turn the secret into the token.
    std::fs::copy(&token_path, &secret_path).unwrap();
    let replaced = TokenManager::get_or_create_webhook_secret(&secret_path, &token).unwrap();
    assert_ne!(replaced, token);
    let kept = TokenManager::get_or_create_webhook_secret(&secret_path, &token).unwrap();
    assert_eq!(replaced, kept);
    assert_eq!(
        TokenManager::get_or_create_token(&token_path).unwrap(),
        token
    );

    std::fs::remove_dir_all(&dir).unwrap();
}
