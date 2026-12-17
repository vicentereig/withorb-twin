use std::{env, fs, path::PathBuf};

fn main() -> std::io::Result<()> {
    println!("cargo:rerun-if-changed=src/routes");
    let mut files = fs::read_dir("src/routes")?
        .map(|entry| entry.map(|e| e.path()))
        .collect::<Result<Vec<_>, _>>()?;
    files.retain(|p| p.extension().is_some_and(|ext| ext == "rs"));
    files.sort();

    let mut modules = String::new();
    let mut calls = String::new();
    for (i, path) in files.iter().enumerate() {
        let path = path.canonicalize()?;
        modules.push_str(&format!("#[path = {path:?}] mod route_{i};\n"));
        calls.push_str(&format!("route_{i}::register(routes)?;\n"));
    }
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    fs::write(
        out.join("routes.rs"),
        format!(
            "{modules}fn register(routes: &mut http::Routes) -> anyhow::Result<()> {{ {calls}Ok(()) }}"
        ),
    )
}
