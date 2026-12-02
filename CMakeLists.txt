cmake_minimum_required(VERSION 3.24)
project(RustRyzomAdmin LANGUAGES CXX)

if(NOT MSVC OR NOT CMAKE_SIZEOF_VOID_P EQUAL 8)
    message(FATAL_ERROR "The native bridge requires a Windows x64 MSVC NeL build")
endif()

set(RYZOM_SOURCE_DIR "${CMAKE_CURRENT_SOURCE_DIR}/../code" CACHE PATH "Ryzom C++ checkout")
set(RYZOM_BUILD_DIR "${CMAKE_CURRENT_SOURCE_DIR}/../build_win32" CACHE PATH "Existing Ryzom CMake build")
set(RYZOM_NATIVE_CONFIG "Debug" CACHE STRING "Configuration of the existing Ryzom libraries")
set_property(CACHE RYZOM_NATIVE_CONFIG PROPERTY STRINGS Debug Release)

if(RYZOM_NATIVE_CONFIG STREQUAL "Debug")
    set(suffix "_d")
    set(vcpkg_subdir "/debug")
    set(png "libpng16d")
    set(zlib "zlibd")
    set(msvc_runtime MultiThreadedDebugDLL)
    set(nel_defines NL_DEBUG _DEBUG)
elseif(RYZOM_NATIVE_CONFIG STREQUAL "Release")
    set(suffix "_r")
    set(vcpkg_subdir "")
    set(png "libpng16")
    set(zlib "zlib")
    set(msvc_runtime MultiThreadedDLL)
    set(nel_defines NL_RELEASE NDEBUG)
else()
    message(FATAL_ERROR "RYZOM_NATIVE_CONFIG must be Debug or Release")
endif()

set(nel_lib "${RYZOM_BUILD_DIR}/lib/${RYZOM_NATIVE_CONFIG}")
set(vcpkg "${RYZOM_BUILD_DIR}/vcpkg_installed/x64-windows")
set(vcpkg_lib "${vcpkg}${vcpkg_subdir}/lib")
set(native_libraries
    "${nel_lib}/ryzom_adminmodules${suffix}.lib"
    "${nel_lib}/nelnet${suffix}.lib"
    "${nel_lib}/nelmisc${suffix}.lib"
    "${nel_lib}/nel_sevenzip${suffix}.lib"
    "${vcpkg_lib}/jpeg.lib"
    "${vcpkg_lib}/gif.lib"
    "${vcpkg_lib}/${png}.lib"
    "${vcpkg_lib}/${zlib}.lib"
    "${vcpkg_lib}/libxml2.lib"
)

foreach(input IN ITEMS "${RYZOM_SOURCE_DIR}/nel/include/nel/net/service.h"
        "${RYZOM_BUILD_DIR}/config.h" ${native_libraries})
    if(NOT EXISTS "${input}")
        message(FATAL_ERROR "Missing ${input}. Build ryzom_admin_service in the upstream ${RYZOM_NATIVE_CONFIG} configuration first.")
    endif()
endforeach()

find_program(CARGO cargo REQUIRED)
set(rust_target "${CMAKE_CURRENT_BINARY_DIR}/cargo")
set(rust_lib "${rust_target}/x86_64-pc-windows-msvc/release/ryzom_admin_service.lib")
file(GLOB_RECURSE rust_sources CONFIGURE_DEPENDS
    "${CMAKE_CURRENT_SOURCE_DIR}/nel/src/*.rs"
    "${CMAKE_CURRENT_SOURCE_DIR}/server/ryzom_admin_service/src/*.rs")

add_custom_command(
    OUTPUT "${rust_lib}"
    COMMAND "${CARGO}" build --locked --offline --release --target x86_64-pc-windows-msvc
        --target-dir "${rust_target}" -p ryzom_admin_service
    DEPENDS Cargo.toml Cargo.lock nel/Cargo.toml server/ryzom_admin_service/Cargo.toml ${rust_sources}
    WORKING_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}"
    VERBATIM
)
add_custom_target(rust_admin_lib DEPENDS "${rust_lib}")

add_executable(ryzom_admin_service WIN32
    server/ryzom_admin_service/native/admin.cpp
    server/ryzom_admin_service/native/service.cpp
)
add_dependencies(ryzom_admin_service rust_admin_lib)
set_property(TARGET ryzom_admin_service PROPERTY MSVC_RUNTIME_LIBRARY "${msvc_runtime}")
target_compile_features(ryzom_admin_service PRIVATE cxx_std_17)
target_compile_options(ryzom_admin_service PRIVATE /utf-8 /EHsc)
target_compile_definitions(ryzom_admin_service PRIVATE
    WIN32 _WINDOWS UNICODE _UNICODE HAVE_CONFIG_H HAVE_X86 HAVE_X64 HAVE_X86_64
    NL_HAS_SSE2 NL_HAS_SSE3 _CRT_SECURE_NO_WARNINGS ${nel_defines})
target_include_directories(ryzom_admin_service PRIVATE
    nel/native
    "${RYZOM_SOURCE_DIR}/nel/include"
    "${RYZOM_SOURCE_DIR}/ryzom/common/src"
    "${RYZOM_SOURCE_DIR}/ryzom/server/src/admin_modules"
    "${RYZOM_BUILD_DIR}"
    "${vcpkg}/include"
)
target_link_libraries(ryzom_admin_service PRIVATE
    "${rust_lib}" ${native_libraries}
    winmm dbghelp kernel32 user32 gdi32 winspool shell32 ole32 oleaut32 uuid comdlg32 advapi32
    ws2_32 bcrypt ntdll userenv
)
