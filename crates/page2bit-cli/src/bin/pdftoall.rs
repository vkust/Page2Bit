use std::env;
use std::process;

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    process::exit(page2bit_cli::run("pdftoall", args));
}
