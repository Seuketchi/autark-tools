//! `autark-netpolicy`: the per-app outbound firewall's daemon (`org.autark.NetPolicy1`).
//!
//! - `autark-netpolicy` or `autark-netpolicy daemon`: run (as root, from `autark-netpolicy.service`).
//! - `autark-netpolicy ruleset`: print the static nft ruleset the daemon loads, for `nft -c -f -`.

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        [] | ["daemon"] => {
            if let Err(err) = autark_netpolicy::runtime::run() {
                eprintln!("autark-netpolicy: {err}");
                std::process::exit(1);
            }
        }
        ["ruleset"] => print!("{}", autark_netpolicy::render::STATIC_RULESET),
        _ => {
            eprintln!("usage: autark-netpolicy [daemon | ruleset]");
            std::process::exit(2);
        }
    }
}
