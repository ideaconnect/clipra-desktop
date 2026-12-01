//! Opens a model on the GPU path; with `CLIPRA_ONNX_VERBOSE=1` ONNX Runtime logs where each node
//! runs: `cargo run -p clipra-ml --example onnx_placement -- <model.onnx>`.
use clipra_ml::onnx::{Device, ModelOptions, OnnxModel};

fn main() {
    let path = std::env::args().nth(1).expect("a model file");
    let model = OnnxModel::from_file(std::path::Path::new(&path), ModelOptions::new(Device::Gpu))
        .expect("open the model");
    println!("{}: {}", model.name(), model.device().name());
}
