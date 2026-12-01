# Marian NMT (browsermt/marian-dev, MIT) and Clipra's bridge to it, as static libraries, for
# offline caption translation on the CPU (ADR 0005, mobile ADR 0007). build.rs configures this
# with the pinned sources it unpacked in MARIAN_SOURCE: Marian and the submodules a CPU build
# needs (sentencepiece, intgemm, ruy, cpuinfo, simd_utils).
cmake_minimum_required(VERSION 3.24)
project(clipra_marian C CXX)

# Every static library in one folder, for cargo to link, with every generator.
foreach(config "" _DEBUG _RELEASE _RELWITHDEBINFO _MINSIZEREL)
    set(CMAKE_ARCHIVE_OUTPUT_DIRECTORY${config} ${CMAKE_BINARY_DIR}/lib)
endforeach()

set(COMPILE_CPU ON CACHE BOOL "" FORCE)
set(COMPILE_CUDA OFF CACHE BOOL "" FORCE)
set(COMPILE_LIBRARY_ONLY ON CACHE BOOL "" FORCE)
set(COMPILE_TESTS OFF CACHE BOOL "" FORCE)
set(COMPILE_EXAMPLES OFF CACHE BOOL "" FORCE)
set(COMPILE_SERVER OFF CACHE BOOL "" FORCE)
set(USE_MKL OFF CACHE BOOL "" FORCE)
set(USE_NCCL OFF CACHE BOOL "" FORCE)
set(USE_MPI OFF CACHE BOOL "" FORCE)
set(USE_FBGEMM OFF CACHE BOOL "" FORCE)
set(USE_DOXYGEN OFF CACHE BOOL "" FORCE)
set(USE_CCACHE OFF CACHE BOOL "" FORCE)
set(USE_SENTENCEPIECE ON CACHE BOOL "" FORCE)
set(USE_STATIC_LIBS ON CACHE BOOL "" FORCE)
set(SPM_ENABLE_TCMALLOC OFF CACHE BOOL "" FORCE)
set(SPM_ENABLE_SHARED OFF CACHE BOOL "" FORCE)
# Ruy multiplies the float matrices (no BLAS to find or ship); the int8 products use intgemm on
# x86-64, which picks SSSE3, AVX2 or AVX-512 at run time, and ruy on arm64, as on mobile.
set(USE_RUY ON CACHE BOOL "" FORCE)
set(USE_RUY_SGEMM ON CACHE BOOL "" FORCE)
if(NOT BUILD_ARCH)
    set(BUILD_ARCH x86-64-v3 CACHE STRING "" FORCE)
endif()

add_subdirectory(${MARIAN_SOURCE} marian EXCLUDE_FROM_ALL)

# Marian builds with its warnings as errors; compilers newer than the ones it was tested with
# warn about code that is fine, so its warnings stay warnings.
if(MSVC)
    target_compile_options(marian PRIVATE /WX-)
else()
    # Some of its headers use uint32_t without <cstdint>, which GCC 13 and later no longer
    # bring in through other standard headers.
    target_compile_options(marian PRIVATE -Wno-error -include cstdint)
endif()

add_library(clipra_marian STATIC clipra_marian.cpp)
# The bridge is compiled as Marian's own sources are (its definitions, such as USE_INTGEMM, and
# its flags), so Marian's headers mean the same in both.
get_directory_property(MARIAN_DEFINITIONS DIRECTORY ${MARIAN_SOURCE}/src COMPILE_DEFINITIONS)
get_directory_property(MARIAN_OPTIONS DIRECTORY ${MARIAN_SOURCE}/src COMPILE_OPTIONS)
target_compile_definitions(clipra_marian PRIVATE ${MARIAN_DEFINITIONS})
target_compile_options(clipra_marian PRIVATE ${MARIAN_OPTIONS})
target_include_directories(clipra_marian PRIVATE
    ${MARIAN_SOURCE}/src
    ${MARIAN_SOURCE}/src/3rd_party
    ${CMAKE_BINARY_DIR}/marian/src)
target_link_libraries(clipra_marian PRIVATE marian)
# cargo links the archives itself: build the ones it needs with the bridge.
add_dependencies(clipra_marian marian)
