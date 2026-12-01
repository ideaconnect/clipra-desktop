# RNNoise (xiph/rnnoise v0.2, BSD-3-Clause; see COPYING and SOURCE.md), built in with its
# trained weights as one static library, the sources mobile's ml/voice/src/main/cpp/CMakeLists.txt
# builds. build.rs configures this; Clipra calls the library's own API (src/rnnoise.rs).
cmake_minimum_required(VERSION 3.24)
project(clipra_rnnoise C)

set(CMAKE_C_STANDARD 99)

# The static library in one folder, for cargo to link, with every generator.
foreach(config "" _DEBUG _RELEASE _RELWITHDEBINFO _MINSIZEREL)
    set(CMAKE_ARCHIVE_OUTPUT_DIRECTORY${config} ${CMAKE_BINARY_DIR}/lib)
endforeach()

add_library(clipra_rnnoise STATIC
    src/celt_lpc.c
    src/denoise.c
    src/kiss_fft.c
    src/nnet.c
    src/nnet_default.c
    src/parse_lpcnet_weights.c
    src/pitch.c
    src/rnn.c
    src/rnnoise_data.c
    src/rnnoise_tables.c
)

target_include_directories(clipra_rnnoise PRIVATE include src)
if(MSVC)
    target_compile_options(clipra_rnnoise PRIVATE /O2)
    # M_PI and the other constants of math.h.
    target_compile_definitions(clipra_rnnoise PRIVATE _USE_MATH_DEFINES)
else()
    target_compile_options(clipra_rnnoise PRIVATE -O3 -Wno-unused-parameter)
endif()
