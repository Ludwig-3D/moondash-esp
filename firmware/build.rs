fn main() {
    println!("cargo::rustc-check-cfg=cfg(esp_idf_esp_wifi_softap_support)");
    embuild::espidf::sysenv::output();
}
