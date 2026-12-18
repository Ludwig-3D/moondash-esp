fn main() {
    println!("cargo::rustc-check-cfg=cfg(esp_idf_esp_wifi_softap_support)");
    // The chip, such as esp32s3, from MCU in .cargo/config.toml, for what differs by
    // chip, like how many camera pictures it decodes.
    println!("cargo::rustc-check-cfg=cfg(esp32, esp32s2, esp32s3, esp32c3, esp32c6, esp32p4)");
    println!("cargo::rerun-if-env-changed=MCU");
    if let Ok(mcu) = std::env::var("MCU") {
        println!("cargo::rustc-cfg={}", mcu.to_lowercase());
    }
    embuild::espidf::sysenv::output();
}
