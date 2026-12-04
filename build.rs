fn main() {
    // Rebuild when SQL migrations change, so `sqlx::migrate!` never embeds a stale set.
    println!("cargo:rerun-if-changed=migrations");
}
