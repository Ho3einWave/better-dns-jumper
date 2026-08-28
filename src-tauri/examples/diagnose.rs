//! Prints what the platform backend sees on this machine.
//!
//! `cargo run --example diagnose`
//!
//! Written for Linux bug reports, where the first question is always which resolver was
//! detected and which interface auto-selection picked. It answers both without needing
//! the GUI, a display server, or any privileges — everything here is read-only.

use better_dns_jumper_lib::platform;

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info"))
        .format_timestamp(None)
        .init();

    let caps = platform::capabilities();
    println!("\n== platform ==");
    println!("  os               {}", caps.os);
    println!("  dns backend      {}", caps.dns_backend);
    println!("  per-interface    {}", caps.per_interface);
    println!("  ipv6 dns         {}", caps.supports_ipv6_dns);
    println!("  privileged now   {}", caps.privileged);
    if let Some(warning) = &caps.warning {
        println!("  warning          {}", warning);
    }

    println!("\n== auto-selected interface ==");
    match platform::best_interface_index() {
        Ok(index) => println!("  index {}", index),
        Err(e) => println!("  none: {}", e),
    }

    println!("\n== interfaces ==");
    match platform::list_interfaces() {
        Ok(interfaces) => {
            for i in interfaces {
                println!(
                    "  #{:<4} {:<20} type={:<4} up={:<5} disabled={:<5}",
                    i.interface_index, i.name, i.if_type, i.is_up, i.is_admin_disabled
                );
                println!("        {}", i.description);
                println!("        addresses {:?}", i.ip_addresses);
                println!("        gateways  {:?}", i.gateways);
                println!("        dns       {:?}", i.dns_servers);
            }
        }
        Err(e) => println!("  could not enumerate: {}", e),
    }
}
