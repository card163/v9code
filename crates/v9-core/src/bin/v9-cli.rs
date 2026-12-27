fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    println!("{}", v9_core::cli::dispatch(&args)?);
    Ok(())
}
