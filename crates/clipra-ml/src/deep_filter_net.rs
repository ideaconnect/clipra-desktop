//! DeepFilterNet 3's network on ONNX Runtime, ported from mobile `ml:voice`'s
//! `OnnxDeepFilterModel`: the encoder, the ERB decoder and the deep filter decoder of the
//! official export (`enc.onnx`, `erb_dec.onnx`, `df_dec.onnx`), behind `clipra-audio`'s
//! [`DeepFilterModel`], so [`DeepFilterNet`] (the libDF signal processing) cleans a voice with
//! it.

use std::path::Path;

use clipra_audio::deep_filter::{NB_DF, NB_ERB};
use clipra_audio::{DeepFilterModel, DeepFilterNet};

use crate::catalog::ModelCatalog;
use crate::onnx::{Device, Input, ModelOptions, OnnxError, OnnxModel, Tensor};
use crate::store::ModelStore;

/// The model's files, as the AI models manager installs them.
pub const FILES: [&str; 3] = ["enc.onnx", "erb_dec.onnx", "df_dec.onnx"];

/// Where DeepFilterNet 3 runs by default: the CPU, a recorded exception to "GPU first" (ADR
/// 0005). On the reference machine 10 s of speech takes 0.11 s on four CPU threads and 0.74 s
/// on the WebGPU provider, whose recurrent layers run step by step, one small dispatch each.
/// `cargo run --release -p clipra-ml --example onnx_bench` measures it again.
pub const DEFAULT_DEVICE: Device = Device::Cpu;

/// What the encoder hands both decoders.
#[derive(Clone, Debug)]
pub struct Encoding {
    emb: Tensor,
    e0: Tensor,
    e1: Tensor,
    e2: Tensor,
    e3: Tensor,
    c0: Tensor,
}

/// The three stages of DeepFilterNet 3, each in a session of its own.
#[derive(Debug)]
pub struct OnnxDeepFilterModel {
    encoder: OnnxModel,
    erb_decoder: OnnxModel,
    df_decoder: OnnxModel,
}

impl OnnxDeepFilterModel {
    /// The network from the folder with [`FILES`].
    pub fn open(folder: &Path, options: ModelOptions) -> Result<Self, OnnxError> {
        let open = |name: &str| OnnxModel::from_file(&folder.join(name), options);
        Ok(Self {
            encoder: open(FILES[0])?,
            erb_decoder: open(FILES[1])?,
            df_decoder: open(FILES[2])?,
        })
    }

    /// The network installed in `store` (the catalog's DeepFilterNet 3); `None` when it is not
    /// downloaded.
    pub fn installed(store: &ModelStore, options: ModelOptions) -> Option<Result<Self, OnnxError>> {
        let model = &ModelCatalog::get().deep_filter_net;
        let encoder = store.file(model, FILES[0])?;
        Some(Self::open(encoder.parent()?, options))
    }

    /// Where the network runs: the GPU only if all three stages do.
    pub fn device(&self) -> Device {
        let all = [&self.encoder, &self.erb_decoder, &self.df_decoder];
        if all.iter().all(|m| m.device() == Device::Gpu) {
            Device::Gpu
        } else {
            Device::Cpu
        }
    }
}

/// DeepFilterNet 3 speech enhancement with the network from `folder`.
pub fn deep_filter_net(
    folder: &Path,
    options: ModelOptions,
) -> Result<DeepFilterNet<OnnxDeepFilterModel>, OnnxError> {
    Ok(DeepFilterNet::new(OnnxDeepFilterModel::open(
        folder, options,
    )?))
}

fn input<'a>(name: &'a str, tensor: &'a Tensor) -> Input<'a> {
    Input::new(name, &tensor.shape, &tensor.data)
}

impl DeepFilterModel for OnnxDeepFilterModel {
    type Encoding = Encoding;
    type Error = OnnxError;

    fn encode(&mut self, erb: &[f32], spec: &[f32], frames: usize) -> Result<Encoding, OnnxError> {
        let erb_shape = [1, 1, frames, NB_ERB];
        let spec_shape = [1, 2, frames, NB_DF];
        let mut out = self.encoder.run_for(
            &[
                Input::new("feat_erb", &erb_shape, erb),
                Input::new("feat_spec", &spec_shape, spec),
            ],
            &["emb", "e0", "e1", "e2", "e3", "c0"],
        )?;
        let mut next = || out.remove(0);
        Ok(Encoding {
            emb: next(),
            e0: next(),
            e1: next(),
            e2: next(),
            e3: next(),
            c0: next(),
        })
    }

    fn decode_erb(&mut self, encoding: &Encoding) -> Result<Vec<f32>, OnnxError> {
        let mut out = self.erb_decoder.run(&[
            input("emb", &encoding.emb),
            input("e3", &encoding.e3),
            input("e2", &encoding.e2),
            input("e1", &encoding.e1),
            input("e0", &encoding.e0),
        ])?;
        Ok(out.swap_remove(0).data)
    }

    fn decode_df(&mut self, encoding: &Encoding) -> Result<Vec<f32>, OnnxError> {
        let mut out = self.df_decoder.run_for(
            &[input("emb", &encoding.emb), input("c0", &encoding.c0)],
            &["coefs"],
        )?;
        Ok(out.swap_remove(0).data)
    }
}
