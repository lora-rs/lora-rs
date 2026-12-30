fn main() {
    println!("cargo::rustc-link-arg=--nmagic");
    println!("cargo::rustc-link-arg-bin=smoke=-T../../examples/link_ram_cortex_m.x");
    println!("cargo::rustc-link-arg-tests=-Tlink.x");
    println!("cargo::rustc-link-arg-tests=-Tembedded-test.x");
    println!("cargo::rustc-link-arg=-Tdefmt.x");
    println!("cargo::rustc-check-cfg=cfg(rust_analyzer)");
    println!("cargo::rerun-if-changed=memory.x");
    println!("cargo::rerun-if-changed=../../examples/link_ram_cortex_m.x");
}
