# whisper.cpp (ggml-org/whisper.cpp, MIT) and Clipra's bridge to it, as static libraries.
# build.rs configures this with the pinned releases it unpacked: whisper.cpp in WHISPER_SOURCE
# and, for the Vulkan backend, the SPIR-V headers in SPIRV_HEADERS_SOURCE (ADR 0005).
cmake_minimum_required(VERSION 3.24)
project(clipra_whisper C CXX)

set(CMAKE_C_STANDARD 11)
set(CMAKE_CXX_STANDARD 17)

# Every static library in one folder, for cargo to link, with every generator.
foreach(config "" _DEBUG _RELEASE _RELWITHDEBINFO _MINSIZEREL)
    set(CMAKE_ARCHIVE_OUTPUT_DIRECTORY${config} ${CMAKE_BINARY_DIR}/lib)
endforeach()

if(GGML_VULKAN)
    # ggml's Vulkan backend looks for the SPIR-V headers with find_package and includes them
    # from the system, which not every system has: the pinned release stands in for both.
    include(FetchContent)
    set(SPIRV_HEADERS_ENABLE_TESTS OFF CACHE BOOL "" FORCE)
    set(SPIRV_HEADERS_ENABLE_INSTALL OFF CACHE BOOL "" FORCE)
    FetchContent_Declare(SPIRV-Headers SOURCE_DIR ${SPIRV_HEADERS_SOURCE} OVERRIDE_FIND_PACKAGE)
    FetchContent_MakeAvailable(SPIRV-Headers)
endif()

add_subdirectory(${WHISPER_SOURCE} whisper)

if(GGML_VULKAN)
    target_link_libraries(ggml-vulkan PRIVATE SPIRV-Headers::SPIRV-Headers)
endif()

add_library(clipra_whisper STATIC clipra_whisper.c)
target_link_libraries(clipra_whisper PRIVATE whisper)
