//! Replace the wallet key of an XMTP inbox without changing the inbox id.
//!
//!   cargo run --release --example rotate_wallet            # look: prints the inbox state and the plan
//!   cargo run --release --example rotate_wallet -- --go    # do it
//!
//! Env (the daemon's own): XMTP_KEY_FILE (the OLD wallet key), XMTP_DB_KEY_FILE, XMTP_DB_DIR,
//! XMTP_ENV; plus XMTP_NEW_KEY_FILE (the NEW wallet key; created if missing, never printed).
//! THE DAEMON MUST BE STOPPED: this opens the same local databases.
//!
//! What a rotation really is: removing a wallet from
//! an inbox also REVOKES EVERY INSTALLATION THAT WALLET CREATED. So the old installation cannot
//! be kept. The new wallet gets its own installation first, the old installation brings it into
//! every conversation, and only then is the old wallet removed:
//!
//!   A. old installation: add the new wallet to the inbox        (signed by the new wallet)
//!   B. new wallet: open a NEW local database = a new installation of the same inbox
//!   C. old installation: add the new installation to every conversation
//!   D. new installation: sync; it must now see every conversation the old one had.
//!      If one is missing the run STOPS here, before anything that cannot be undone.
//!   E. make the new wallet the recovery wallet (signed by the OLD wallet), then remove the old
//!      wallet (signed by the new one). This revokes the old wallet's installations, all of them.
//!
//! Each of A, the two halves of E, and B is an identity update (an inbox has 256 for life).
//! A step already done is skipped, so a run that stopped half way can be run again.
//! After it: start the daemon with XMTP_KEY_FILE pointing at the new key. Same inbox id and the
//! same conversations (same topics); the message history of the old local database is not
//! carried over, and the old database files stay on disk, unused.

use std::collections::BTreeSet;
use std::path::PathBuf;

use anyhow::{anyhow, Context, Result};
use xmtp_daemon::api::groups::InboxStateInfo;
use xmtp_daemon::api::{client, conversations, inbox, signing};

fn env_path(var: &str, default: &str) -> PathBuf {
    std::env::var_os(var).map(PathBuf::from).unwrap_or_else(|| PathBuf::from(default))
}

fn read_key(path: &PathBuf, what: &str) -> Result<Vec<u8>> {
    let text = std::fs::read_to_string(path).with_context(|| format!("read {what} at {}", path.display()))?;
    let key = hex::decode(text.trim().trim_start_matches("0x")).with_context(|| format!("{what} is not hex"))?;
    if key.len() != 32 {
        return Err(anyhow!("{what} must be 32 bytes"));
    }
    Ok(key)
}

fn all_states() -> Option<Vec<String>> {
    Some(vec!["allowed".into(), "unknown".into(), "denied".into()])
}

async fn show(label: &str) -> Result<InboxStateInfo> {
    let s = inbox::get_inbox_state(true).await?;
    println!("{label}: inbox {}", s.inbox_id);
    for i in &s.identities {
        println!("  wallet   {}", i.identifier);
    }
    println!("  recovery {}", s.recovery_identity.identifier);
    println!("  installations {}", s.installations.len());
    Ok(s)
}

async fn topics() -> Result<BTreeSet<String>> {
    conversations::sync_all(all_states()).await?;
    Ok(conversations::list_conversations(None).await?.into_iter().map(|c| c.topic).collect())
}

fn has(s: &InboxStateInfo, a: &str) -> bool {
    s.identities.iter().any(|i| i.identifier.to_lowercase() == a)
}

async fn run() -> Result<()> {
    let go = std::env::args().any(|a| a == "--go");
    let env = std::env::var("XMTP_ENV").unwrap_or_else(|_| "production".into());
    let old_path = env_path("XMTP_KEY_FILE", "secrets/bot.key");
    let new_path = std::env::var_os("XMTP_NEW_KEY_FILE").map(PathBuf::from)
        .ok_or_else(|| anyhow!("set XMTP_NEW_KEY_FILE (where the new wallet key is, or will be created)"))?;
    let db_key = read_key(&env_path("XMTP_DB_KEY_FILE", "secrets/db.key"), "db key")?;
    let old_key = read_key(&old_path, "old wallet key")?;
    let old_addr = client::address_from_private_key(old_key.clone())?.to_lowercase();

    if !new_path.exists() {
        if !go {
            println!("the new key does not exist yet; --go creates it at {}", new_path.display());
        } else {
            if let Some(dir) = new_path.parent() {
                std::fs::create_dir_all(dir).ok();
            }
            std::fs::write(&new_path, hex::encode(client::generate_private_key())).context("write the new key")?;
            println!("created the new wallet key at {}", new_path.display());
        }
    }
    let new_key = if new_path.exists() { Some(read_key(&new_path, "new wallet key")?) } else { None };
    let new_addr = match &new_key {
        Some(k) => Some(client::address_from_private_key(k.clone())?.to_lowercase()),
        None => None,
    };
    println!("env {env} | old wallet {old_addr} | new wallet {}", new_addr.clone().unwrap_or_else(|| "(not created)".into()));

    // ---- A: the old installation
    client::initialize_client(old_key.clone(), db_key.clone(), env.clone()).await
        .context("could not open the inbox with the OLD key (already rotated? then start the daemon on the new key)")?;
    let before = show("before").await?;
    let old_topics = topics().await?;
    println!("  conversations on the old installation: {}", old_topics.len());
    if !go {
        println!("plan: add the new wallet; give it its own installation; bring that installation into the {} conversations; then make the new wallet the recovery wallet and remove {old_addr} (which revokes the {} installation(s) it created).", old_topics.len(), before.installations.len());
        println!("nothing changed. Run again with --go (the daemon must be stopped).");
        client::close_client().await?;
        return Ok(());
    }
    let new_key = new_key.ok_or_else(|| anyhow!("no new key"))?;
    let new_addr = new_addr.ok_or_else(|| anyhow!("no new address"))?;
    if has(&before, &new_addr) {
        println!("A. the new wallet is already in the inbox");
    } else {
        signing::add_account(new_key.clone()).await?;
        println!("A. added the new wallet {new_addr}");
    }
    client::close_client().await?;

    // ---- B: the new wallet's own installation (a new local database)
    client::initialize_client(new_key.clone(), db_key.clone(), env.clone()).await?;
    let b = inbox::get_inbox_state(true).await?;
    if b.inbox_id != before.inbox_id {
        client::close_client().await?;
        return Err(anyhow!("the new wallet opened a different inbox ({}); stopping", b.inbox_id));
    }
    println!("B. the new wallet's installation is registered; the inbox has {} installation(s)", b.installations.len());
    client::close_client().await?;

    // ---- C: the old installation brings the new one into every conversation
    client::initialize_client(old_key.clone(), db_key.clone(), env.clone()).await?;
    conversations::sync_all(all_states()).await?;
    let (ok, failed) = conversations::update_installations_everywhere().await?;
    println!("C. conversations updated: {ok}, failed: {}", failed.len());
    client::close_client().await?;

    // ---- D: the new installation must see them all
    client::initialize_client(new_key.clone(), db_key.clone(), env.clone()).await?;
    let mut new_topics = topics().await?;
    for _ in 0..5 {
        if old_topics.is_subset(&new_topics) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_secs(3)).await;
        new_topics = topics().await?;
    }
    let missing: Vec<&String> = old_topics.difference(&new_topics).collect();
    println!("D. the new installation sees {} of {} conversations", old_topics.len() - missing.len(), old_topics.len());
    if !missing.is_empty() {
        for t in missing.iter().take(20) {
            println!("   missing {t}");
        }
        client::close_client().await?;
        return Err(anyhow!("{} conversation(s) did not reach the new installation. NOTHING irreversible was done: the old wallet is still in the inbox and still its recovery. Run again, or look at the missing ones.", missing.len()));
    }

    // ---- E: recovery, then remove the old wallet (revokes its installations)
    let mid = inbox::get_inbox_state(true).await?;
    if mid.recovery_identity.identifier.to_lowercase() == new_addr {
        println!("E1. the new wallet is already the recovery wallet");
    } else {
        signing::change_recovery(old_key.clone(), new_addr.clone()).await?;
        println!("E1. the recovery wallet is now {new_addr}");
    }
    let mid = inbox::get_inbox_state(true).await?;
    if !has(&mid, &old_addr) {
        println!("E2. the old wallet is already out of the inbox");
    } else {
        signing::remove_account(new_key.clone(), old_addr.clone()).await?;
        println!("E2. removed the old wallet {old_addr}");
    }
    let after = show("after").await?;
    client::close_client().await?;
    let ok = after.inbox_id == before.inbox_id
        && after.identities.len() == 1
        && has(&after, &new_addr)
        && after.recovery_identity.identifier.to_lowercase() == new_addr
        && !after.installations.is_empty();
    if !ok {
        return Err(anyhow!("the inbox is not in the expected end state"));
    }
    println!("done: same inbox {}, one wallet {new_addr}, {} conversations. Start the daemon with XMTP_KEY_FILE={}",
        after.inbox_id, old_topics.len(), new_path.display());
    Ok(())
}

fn main() -> Result<()> {
    // Same reason as main.rs: libxmtp futures need a big stack on Windows.
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_stack_size(16 * 1024 * 1024)
        .build()?;
    rt.block_on(async { tokio::spawn(run()).await? })
}
