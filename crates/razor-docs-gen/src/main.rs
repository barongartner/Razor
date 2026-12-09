//! `cargo run -p razor-docs-gen`: rewrite the generated block in
//! `docs/Effects, Color and Audio.md` from the registry.

fn main() {
    let path = razor_docs_gen::doc_file();
    let doc = std::fs::read_to_string(&path).unwrap_or_default();
    let new = razor_docs_gen::splice(&doc);
    if new == doc {
        println!("{} is already current", razor_docs_gen::DOC_PATH);
        return;
    }
    std::fs::write(&path, new).expect("write the doc");
    println!("updated {}", razor_docs_gen::DOC_PATH);
}
