fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo:rerun-if-changed=api");
    let mut config = tonic_prost_build::Config::new();
    config.protoc_executable(protoc_bin_vendored::protoc_bin_path()?);
    tonic_prost_build::configure().compile_with_config(config, &["api/v1/transcription.proto", "api/management.proto"], &["api"])?;
    #[cfg(feature = "desktop")]
    tauri_build::build();
    Ok(())
}
