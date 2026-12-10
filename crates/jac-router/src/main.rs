use std::io::{self, Read, Write};

fn main() {
    let mut input = String::new();
    if let Err(e) = io::stdin().read_to_string(&mut input) {
        eprintln!("jac-router stdin error: {e}");
        std::process::exit(1);
    }
    let req: jac_router::RouteRequest = match serde_json::from_str(&input) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("jac-router invalid JSON: {e}");
            std::process::exit(2);
        }
    };
    let resp = jac_router::route_board(&req);
    let out = serde_json::to_string(&resp).unwrap_or_else(|e| {
        format!(r#"{{"ok":false,"error":"serialize failed: {}"}}"#, e)
    });
    let _ = io::stdout().write_all(out.as_bytes());
}
