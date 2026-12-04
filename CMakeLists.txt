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

function(native_adapter source patch directory output)
    # Apply each adapter patch to a build-directory copy of its upstream module.
    set(patch "${CMAKE_CURRENT_SOURCE_DIR}/${patch}")
    set(directory "${CMAKE_CURRENT_BINARY_DIR}/${directory}")
    get_filename_component(name "${source}" NAME)
    set(generated "${directory}/${name}")
    set_property(DIRECTORY APPEND PROPERTY CMAKE_CONFIGURE_DEPENDS
        "${source}" "${patch}")
    file(MAKE_DIRECTORY "${directory}")
    file(READ "${source}" upstream)
    string(REPLACE "\r\n" "\n" upstream "${upstream}")
    file(WRITE "${generated}" "${upstream}")
    execute_process(COMMAND "${CMAKE_COMMAND}" -E env --unset=GIT_DIR --unset=GIT_WORK_TREE
        "GIT_CEILING_DIRECTORIES=${CMAKE_CURRENT_BINARY_DIR}"
        "${GIT_EXECUTABLE}" apply --no-index --ignore-space-change "${patch}"
        WORKING_DIRECTORY "${directory}"
        COMMAND_ERROR_IS_FATAL ANY)
    set(${output} "${generated}" PARENT_SCOPE)
endfunction()

find_package(Git REQUIRED)
set(nel_net "${RYZOM_SOURCE_DIR}/nel/src/net")
set(nel_network_sources)
foreach(module IN ITEMS sock listen_sock buf_sock unified_network)
    native_adapter("${nel_net}/${module}.cpp" "nel/native/${module}.patch" nel-network-source source)
    list(APPEND nel_network_sources "${source}")
endforeach()

# These objects replace the corresponding NeL static-library members for the
# Rust-backed services. The upstream checkout and other executables are separate.
add_library(nel_network_adapter OBJECT ${nel_network_sources} nel/native/naming_client.cpp)
set_property(TARGET nel_network_adapter PROPERTY MSVC_RUNTIME_LIBRARY "${msvc_runtime}")
target_compile_features(nel_network_adapter PRIVATE cxx_std_17)
target_compile_options(nel_network_adapter PRIVATE /utf-8 /EHsc)
target_compile_definitions(nel_network_adapter PRIVATE
    WIN32 _WINDOWS UNICODE _UNICODE HAVE_CONFIG_H HAVE_X86 HAVE_X64 HAVE_X86_64
    NL_HAS_SSE2 NL_HAS_SSE3 _CRT_SECURE_NO_WARNINGS ${nel_defines})
target_include_directories(nel_network_adapter PRIVATE
    nel/native
    "${nel_net}"
    "${RYZOM_SOURCE_DIR}/nel/include"
    "${RYZOM_BUILD_DIR}"
    "${vcpkg}/include"
)

find_program(CARGO cargo REQUIRED)
set(rust_target "${CMAKE_CURRENT_BINARY_DIR}/cargo")
set(rust_lib "${rust_target}/x86_64-pc-windows-msvc/release/ryzom_admin_service.lib")
file(GLOB_RECURSE rust_sources CONFIGURE_DEPENDS
    "${CMAKE_CURRENT_SOURCE_DIR}/common/src/*.rs"
    "${CMAKE_CURRENT_SOURCE_DIR}/nel/src/*.rs"
    "${CMAKE_CURRENT_SOURCE_DIR}/server/admin_executor_service/src/*.rs"
    "${CMAKE_CURRENT_SOURCE_DIR}/server/ryzom_admin_service/src/*.rs")

add_custom_command(
    OUTPUT "${rust_lib}"
    COMMAND "${CARGO}" build --locked --offline --release --target x86_64-pc-windows-msvc
        --target-dir "${rust_target}" -p ryzom_admin_service
    DEPENDS Cargo.toml Cargo.lock common/Cargo.toml nel/Cargo.toml
        server/admin_executor_service/Cargo.toml server/ryzom_admin_service/Cargo.toml ${rust_sources}
    WORKING_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}"
    VERBATIM
)
add_custom_target(rust_admin_lib DEPENDS "${rust_lib}")

add_executable(ryzom_admin_service WIN32
    server/admin_executor_service/native/executor.cpp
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
    nel_network_adapter "${rust_lib}" ${native_libraries}
    winmm dbghelp kernel32 user32 gdi32 winspool shell32 ole32 oleaut32 uuid comdlg32 advapi32
    ws2_32 bcrypt ntdll userenv
)

option(RYZOM_BUILD_BACKUP_SERVICE "Build the Rust-backed backup service" ON)
option(RYZOM_BUILD_LOGGER_SERVICE "Build the Rust-backed logger service" ON)
option(RYZOM_BUILD_MAIL_FORUM_SERVICE "Build the Rust-backed mail and forum service" ON)
option(RYZOM_BUILD_SHARD_UNIFIER_SERVICE "Build the Rust-backed shard unifier service" ON)

function(add_rust_shard_service name)
    set(target "ryzom_${name}")
    set(service_cpp "${RYZOM_SOURCE_DIR}/ryzom/server/src/${name}")
    set(service_lib "${rust_target}/x86_64-pc-windows-msvc/release/${name}.lib")
    set(shard_native_libraries
        "${nel_lib}/ryzom_gameshare${suffix}.lib"
        "${nel_lib}/ryzom_servershare${suffix}.lib"
        "${nel_lib}/nelgeorges${suffix}.lib"
        "${nel_lib}/nelligo${suffix}.lib"
        "${nel_lib}/nelpacs${suffix}.lib"
    )
    if(NOT name STREQUAL "shard_unifier_service")
        list(APPEND shard_native_libraries "${vcpkg}/lib/libmariadb.lib")
    endif()
    foreach(input IN LISTS shard_native_libraries)
        if(NOT EXISTS "${input}")
            message(FATAL_ERROR "Missing ${input}. Build ${target} in the upstream ${RYZOM_NATIVE_CONFIG} configuration first.")
        endif()
    endforeach()

    file(GLOB_RECURSE service_rust_sources CONFIGURE_DEPENDS
        "${CMAKE_CURRENT_SOURCE_DIR}/common/src/*.rs"
        "${CMAKE_CURRENT_SOURCE_DIR}/nel/src/*.rs"
        "${CMAKE_CURRENT_SOURCE_DIR}/server/${name}/src/*.rs")
    if(name STREQUAL "shard_unifier_service")
        file(GLOB_RECURSE mysql_rust_sources CONFIGURE_DEPENDS
            "${CMAKE_CURRENT_SOURCE_DIR}/common/mysql/src/*.rs")
        list(APPEND service_rust_sources common/mysql/Cargo.toml ${mysql_rust_sources})
    endif()
    add_custom_command(
        OUTPUT "${service_lib}"
        COMMAND "${CARGO}" build --locked --offline --release --target x86_64-pc-windows-msvc
            --target-dir "${rust_target}" -p "${name}"
        DEPENDS Cargo.toml Cargo.lock common/Cargo.toml nel/Cargo.toml
            "server/${name}/Cargo.toml" ${service_rust_sources}
        WORKING_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}"
        VERBATIM
    )
    add_custom_target("rust_${name}_lib" DEPENDS "${service_lib}")
    add_executable("${target}" WIN32 ${ARGN})
    add_dependencies("${target}" "rust_${name}_lib")
    set_property(TARGET "${target}" PROPERTY MSVC_RUNTIME_LIBRARY "${msvc_runtime}")
    target_compile_features("${target}" PRIVATE cxx_std_17)
    target_compile_options("${target}" PRIVATE /utf-8 /EHsc)
    target_compile_definitions("${target}" PRIVATE
        WIN32 _WINDOWS UNICODE _UNICODE HAVE_CONFIG_H HAVE_X86 HAVE_X64 HAVE_X86_64
        NL_HAS_SSE2 NL_HAS_SSE3 _CRT_SECURE_NO_WARNINGS ${nel_defines})
    target_include_directories("${target}" PRIVATE
        nel/native
        "${service_cpp}"
        "${RYZOM_SOURCE_DIR}/nel/include"
        "${RYZOM_SOURCE_DIR}/ryzom/common/src"
        "${RYZOM_SOURCE_DIR}/ryzom/server/src"
        "${RYZOM_BUILD_DIR}"
        "${vcpkg}/include"
        "${vcpkg}/include/mysql"
    )
    target_link_libraries("${target}" PRIVATE
        nel_network_adapter "${service_lib}" ${native_libraries} ${shard_native_libraries}
        winmm dbghelp kernel32 user32 gdi32 winspool shell32 ole32 oleaut32 uuid comdlg32 advapi32
        ws2_32 bcrypt ntdll userenv
    )
endfunction()

if(RYZOM_BUILD_BACKUP_SERVICE)
    set(backup_cpp "${RYZOM_SOURCE_DIR}/ryzom/server/src/backup_service")
    add_rust_shard_service(backup_service
        server/backup_service/native/file_access.cpp
        server/backup_service/native/service.cpp
        "${backup_cpp}/backup_service_mod.cpp"
        "${backup_cpp}/commands.cpp"
        "${backup_cpp}/web_connection.cpp"
    )
endif()

if(RYZOM_BUILD_LOGGER_SERVICE)
    set(logger_cpp "${RYZOM_SOURCE_DIR}/ryzom/server/src/logger_service")
    add_rust_shard_service(logger_service
        server/logger_service/native/logger_service.cpp
        "${logger_cpp}/log_query.cpp"
    )
endif()

if(RYZOM_BUILD_MAIL_FORUM_SERVICE)
    set(mfs_cpp "${RYZOM_SOURCE_DIR}/ryzom/server/src/mail_forum_service")
    add_rust_shard_service(mail_forum_service
        server/mail_forum_service/native/service.cpp
        "${mfs_cpp}/hof_generator.cpp"
        "${mfs_cpp}/shard_stat_db_manager.cpp"
    )
endif()

if(RYZOM_BUILD_SHARD_UNIFIER_SERVICE)
    set(su_cpp "${RYZOM_SOURCE_DIR}/ryzom/server/src/shard_unifier_service")
    set(su_adapter server/shard_unifier_service/native)
    native_adapter("${su_cpp}/character_sync.cpp" "${su_adapter}/character_sync.patch" shard-unifier-source su_sync_source)
    native_adapter("${su_cpp}/ring_session_manager.cpp" "${su_adapter}/ring_session_manager.patch" shard-unifier-source su_session_source)
    add_rust_shard_service(shard_unifier_service
        server/shard_unifier_service/native/chat_unifier.cpp
        server/shard_unifier_service/native/entity_locator.cpp
        server/shard_unifier_service/native/mysql_compat.cpp
        server/shard_unifier_service/native/name_manager.cpp
        server/shard_unifier_service/native/shard_access.cpp
        "${su_sync_source}"
        "${su_cpp}/database_mapping.cpp"
        "${su_cpp}/login_service.cpp"
        "${su_cpp}/mail_forum_notfier_fwd.cpp"
        "${su_cpp}/nel_database_mapping.cpp"
        "${su_session_source}"
        "${su_cpp}/shard_unifier_service.cpp"
        # Use the current implementations when the quickstart libraries predate
        # character rename forwarding and ring column size checks.
        "${RYZOM_SOURCE_DIR}/ryzom/server/src/server_share/mail_forum_validator.cpp"
        "${RYZOM_SOURCE_DIR}/ryzom/server/src/server_share/mysql_wrapper.cpp"
        "${RYZOM_SOURCE_DIR}/nel/src/misc/common.cpp"
    )
    # CharacterSynchronisation keeps the upstream module and uses the Rust-backed
    # name manager's interface for its entity translator messages.
    set_property(SOURCE "${su_sync_source}" APPEND PROPERTY COMPILE_OPTIONS
        "/FI${CMAKE_CURRENT_SOURCE_DIR}/server/shard_unifier_service/native/name_manager.h")
    target_compile_options(ryzom_shard_unifier_service PRIVATE /bigobj)
    target_include_directories(ryzom_shard_unifier_service PRIVATE
        server/shard_unifier_service/native "${vcpkg}/include/libxml2")
    add_custom_command(TARGET ryzom_shard_unifier_service POST_BUILD
        COMMAND "${CMAKE_COMMAND}" -E copy_if_different
            "${vcpkg}${vcpkg_subdir}/bin/libxml2.dll"
            "${vcpkg}${vcpkg_subdir}/bin/${zlib}1.dll"
            "$<TARGET_FILE_DIR:ryzom_shard_unifier_service>"
        VERBATIM
    )
endif()
