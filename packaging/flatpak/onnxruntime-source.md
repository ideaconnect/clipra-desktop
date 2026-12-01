# The source of ONNX Runtime 1.31.0 in Clipra

`libonnxruntime.so.1` is ONNX Runtime 1.31.0 (MIT), built by `cargo xtask onnxruntime` in
Clipra's repository (and by the `onnxruntime` module of its Flatpak manifest) from:

- https://github.com/pykeio/onnxruntime/archive/refs/tags/v1.31.0.tar.gz, SHA-256 `a7e84230b5d509e48fbd6b73c2453a56345ccb22da34a46dac1f0cb4a2d6507b`: the tag `v1.31.0` (commit
  402979ac1bef89dcd55add41eaa7277c407599eb) in pyke's copy of ONNX Runtime's repository.

with these CMake settings: `CMAKE_BUILD_TYPE=Release CMAKE_INSTALL_LIBDIR=lib CMAKE_POLICY_VERSION_MINIMUM=3.5 FETCHCONTENT_TRY_FIND_PACKAGE_MODE=NEVER onnxruntime_BUILD_SHARED_LIB=ON onnxruntime_USE_WEBGPU=ON onnxruntime_BUILD_DAWN_SHARED_LIBRARY=OFF onnxruntime_ENABLE_DAWN_BACKEND_VULKAN=ON onnxruntime_ENABLE_DAWN_BACKEND_D3D12=OFF onnxruntime_USE_TELEMETRY=OFF onnxruntime_ENABLE_PYTHON=OFF onnxruntime_BUILD_UNIT_TESTS=OFF onnxruntime_RUN_ONNX_TESTS=OFF onnxruntime_BUILD_BENCHMARKS=OFF onnxruntime_USE_MIMALLOC=OFF onnxruntime_DEV_MODE=OFF`.

What the library carries, and the folder of its license texts here:

- ONNX Runtime (MIT): `onnxruntime/`
- Abseil (Apache-2.0): `abseil-cpp/`
- Protocol Buffers (BSD-3-Clause): `protobuf/`
- ONNX (Apache-2.0): `onnx/`
- FlatBuffers (Apache-2.0): `flatbuffers/`
- RE2 (BSD-3-Clause): `re2/`
- date (MIT): `date/`
- SafeInt (MIT): `safeint/`
- Microsoft GSL (MIT): `gsl/`
- Boost.Mp11 (BSL-1.0): `mp11/`
- nlohmann/json (MIT): `nlohmann-json/`
- cpuinfo (BSD-2-Clause): `cpuinfo/`
- Eigen (MPL-2.0): `eigen/`
- Dawn and Tint (BSD-3-Clause): `dawn/`
- SPIRV-Headers (MIT): `spirv-headers/`
- SPIRV-Tools (Apache-2.0): `spirv-tools/`
- Vulkan-Headers (Apache-2.0 OR MIT): `vulkan-headers/`
- Vulkan-Utility-Libraries (Apache-2.0): `vulkan-utility-libraries/`

ONNX Runtime's CMake builds these dependencies of its `cmake/deps.txt` into the library, each
from the archive below, checked with SHA-1, with the patches of `cmake/patches/<name>` in ONNX
Runtime's source applied by its build (Eigen gets `cmake/patches/eigen/s390x-build.patch` and
`s390x-build-werror.patch`; Dawn gets `cmake/patches/dawn/*.patch`):

- `abseil_cpp` (`_deps/abseil_cpp-src`): https://github.com/abseil/abseil-cpp/archive/refs/tags/20250814.0.zip, SHA-1 `a9eb1d648cbca4d4d788737e971a6a7a63726b07`, SHA-256 `b2bdcf6682d8cb53df365bcc5d6c318a22e55821d9978a10fdb61404c026daff`
- `date` (`_deps/date-src`): https://github.com/HowardHinnant/date/archive/refs/tags/v3.0.1.zip, SHA-1 `2dac0c81dc54ebdd8f8d073a75c053b04b56e159`, SHA-256 `f4300b96f7a304d4ef9bf6e0fa3ded72159f7f2d0f605bdde3e030a0dba7cf9f`
- `dawn` (`_deps/dawn-src`): https://github.com/google/dawn/archive/refs/tags/v20260916.214021.zip, SHA-1 `514e914f23a0787213c89eed879f74b5e275690d`, SHA-256 `507949fd45d7ca0cfc672617fd1e06ee02ce23c4f32856b342c48133e71d682e`
- `eigen` (`_deps/eigen3-src`): https://github.com/eigen-mirror/eigen/archive/1d8b82b0740839c0de7f1242a3585e3390ff5f33/eigen-1d8b82b0740839c0de7f1242a3585e3390ff5f33.zip, SHA-1 `05b19b49e6fbb91246be711d801160528c135e34`, SHA-256 `6a60d76351f97132669daeeb721d6bf14b008101883ad2d687a3201c5c461eb0`
- `flatbuffers` (`_deps/flatbuffers-src`): https://github.com/google/flatbuffers/archive/refs/tags/v23.5.26.zip, SHA-1 `59422c3b5e573dd192fead2834d25951f1c1670c`, SHA-256 `57bd580c0772fd1a726c34ab8bf05325293bc5f9c165060a898afa1feeeb95e1`
- `json` (`_deps/nlohmann_json-src`): https://github.com/nlohmann/json/archive/refs/tags/v3.11.3.zip, SHA-1 `5e88795165cc8590138d1f47ce94ee567b85b4d6`, SHA-256 `04022b05d806eb5ff73023c280b68697d12b93e1b7267a0b22a1a39ec7578069`
- `microsoft_gsl` (`_deps/gsl-src`): https://github.com/microsoft/GSL/archive/refs/tags/v4.2.1.zip, SHA-1 `1094e3bb7a8af763dcb136ccd676e6e75e614eec`, SHA-256 `c9291d95f5f6e5c561990d06a589b01d89e553d0f366f0ce723dd1788e7a6076`
- `mp11` (`_deps/mp11-src`): https://github.com/boostorg/mp11/archive/refs/tags/boost-1.82.0.zip, SHA-1 `9bc9e01dffb64d9e0773b2e44d2f22c51aace063`, SHA-256 `81431bdc44c439a324e02c07ed067f8f556419fd86f2d8b486ff568df6aac899`
- `onnx` (`_deps/onnx-src`): https://github.com/onnx/onnx/archive/refs/tags/v1.22.0.zip, SHA-1 `2b2cd58ac7a26df5371266149e0c76776330cdf1`, SHA-256 `8dc1181d33529a1249e031226126d0699ac9bdfc571ee530ee3a12f4656f2be3`
- `protobuf` (`_deps/protobuf-src`): https://github.com/protocolbuffers/protobuf/releases/download/v33.6/protobuf-33.6.tar.gz, SHA-1 `051fee744fcca04dab37eb009d49aa3e9546acda`, SHA-256 `16498d7dc7967e9b100632138babd4b86b61592beeccdd556f67539d9c231355`
- `pytorch_cpuinfo` (`_deps/pytorch_cpuinfo-src`): https://github.com/pytorch/cpuinfo/archive/66ee79c038d70dad9f08705b2c9b3e58f6d8f512.zip, SHA-1 `6e2be17c110e4f4184b059303c722b3c5bd080a6`, SHA-256 `b93044263ee072e9be3577bda52f48d5a4dd9fcb80091529471c8d2bfe59219d`
- `re2` (`_deps/re2-src`): https://github.com/google/re2/archive/refs/tags/2024-07-02.zip, SHA-1 `646e1728269cde7fcef990bf4a8e87b047882e88`, SHA-256 `a835fe55fbdcd8e80f38584ab22d0840662c67f2feb36bd679402da9641dc71e`
- `safeint` (`_deps/safeint-src`): https://github.com/dcleblanc/SafeInt/archive/refs/tags/3.0.28.zip, SHA-1 `23f252040ff6cb9f1fd18575b32fa8fb5928daac`, SHA-256 `3ffbd9a2fdff45da77da3e7269e9aa512ea43bed5c38ce8fd8f3d1068a032c3f`

Dawn's build takes these from the commits its `DEPS` file pins (Jinja2 and MarkupSafe run its
code generator and are not in the library):

- `third_party/spirv-headers/src` (`DAWN_SPIRV_HEADERS_DIR`): https://chromium.googlesource.com/external/github.com/KhronosGroup/SPIRV-Headers at `04fd3caa1e8267e4d95c806cad901181728e1006` (the same commit: https://github.com/KhronosGroup/SPIRV-Headers/archive/04fd3caa1e8267e4d95c806cad901181728e1006.tar.gz, SHA-256 `392f4801409aad9c4f1b77745f179952fd6264e4c8bd0fc1bc45dfa6807bf6d0`)
- `third_party/spirv-tools/src` (`DAWN_SPIRV_TOOLS_DIR`): https://chromium.googlesource.com/external/github.com/KhronosGroup/SPIRV-Tools at `25318da789b94854908a15b4c718145e4e63fc87` (the same commit: https://github.com/KhronosGroup/SPIRV-Tools/archive/25318da789b94854908a15b4c718145e4e63fc87.tar.gz, SHA-256 `dd0f42179f4cb339ff116f4f225f8388feeedd1ad6d250620ebc4845822e9997`)
- `third_party/vulkan-headers/src` (`DAWN_VULKAN_HEADERS_DIR`): https://chromium.googlesource.com/external/github.com/KhronosGroup/Vulkan-Headers at `ee2ec5fd83dafce291024683b50dc89219333076` (the same commit: https://github.com/KhronosGroup/Vulkan-Headers/archive/ee2ec5fd83dafce291024683b50dc89219333076.tar.gz, SHA-256 `df7a152381a7fdaf98e36de7716b8d6d6ead776764bc76d1a1aef9049d1bca89`)
- `third_party/vulkan-utility-libraries/src` (`DAWN_VULKAN_UTILITY_LIBRARIES_DIR`): https://chromium.googlesource.com/external/github.com/KhronosGroup/Vulkan-Utility-Libraries at `930a38bce146cf85c5bd7cb00fa33a66c640c0c6` (the same commit: https://github.com/KhronosGroup/Vulkan-Utility-Libraries/archive/930a38bce146cf85c5bd7cb00fa33a66c640c0c6.tar.gz, SHA-256 `6d1f6fa01e756c0a3bf4e902e80c43b01aa77c8887ff252daa04425d2c0340bf`)
- `third_party/jinja2` (`DAWN_JINJA2_DIR`): https://chromium.googlesource.com/chromium/src/third_party/jinja2 at `c3027d884967773057bf74b957e3fea87e5df4d7`
- `third_party/markupsafe` (`DAWN_MARKUPSAFE_DIR`): https://chromium.googlesource.com/chromium/src/third_party/markupsafe at `4256084ae14175d38a3ff7d739dca83ae49ccec6`

Eigen is licensed under the Mozilla Public License 2.0 (`eigen/COPYING.MPL2`); its source is
the archive above with those two patches.
