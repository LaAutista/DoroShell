cmake_minimum_required(VERSION 3.22)
project(DoroShell LANGUAGES CXX)
set(CMAKE_CXX_STANDARD 20)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_CXX_EXTENSIONS OFF)
include(GNUInstallDirs)
include(CTest)
find_package(Qt6 REQUIRED COMPONENTS Widgets DBus Network)
set(DOROSHELL_PRIVATE_XVFB "" CACHE FILEPATH "Private Xvfb executable for native integration tests")
# The patched PCManFM and input settings pin these helpers by SHA-256, so Cargo builds them first.
# Same target directory and flags as native/maintenance/stage-rust.cmake: it stages these exact files.
find_program(DOROSHELL_CARGO cargo REQUIRED)
set(DOROSHELL_CARGO_TARGET_DIR "${CMAKE_BINARY_DIR}/cargo-target" CACHE PATH "Cargo build artifacts shared by DoroShell updates")
set(rust_bin "${DOROSHELL_CARGO_TARGET_DIR}/release")
add_custom_target(doroshell-rust-helpers
    COMMAND "${DOROSHELL_CARGO}" build --release --locked --jobs 3 --manifest-path "${PROJECT_SOURCE_DIR}/rust/Cargo.toml"
        --target-dir "${DOROSHELL_CARGO_TARGET_DIR}" --workspace --bins
    BYPRODUCTS "${rust_bin}/doroshell-display" "${rust_bin}/doroshell-input-preferences" "${rust_bin}/doroshell-wallpaper"
    USES_TERMINAL VERBATIM)
foreach(helper doroshell-display doroshell-input-preferences doroshell-wallpaper)
    add_executable(${helper} IMPORTED GLOBAL)
    set_target_properties(${helper} PROPERTIES IMPORTED_LOCATION "${rust_bin}/${helper}")
    add_dependencies(${helper} doroshell-rust-helpers)
endforeach()
option(DOROSHELL_BUILD_LXQT_PANEL "Enable the isolated patched LXQt panel build target" OFF)
if(DOROSHELL_BUILD_LXQT_PANEL)
    add_subdirectory(native/upstream)
endif()
add_subdirectory(native/maintenance)
add_subdirectory(native/migration)
install(FILES menu/start.svg DESTINATION "${CMAKE_INSTALL_DATADIR}/doroshell")
install(FILES assets/doro/start.png DESTINATION "${CMAKE_INSTALL_DATADIR}/doroshell" OPTIONAL)

if(DOROSHELL_BUILD_LXQT_PANEL)
    set(bundle_bin "${CMAKE_BINARY_DIR}/native/upstream/runtime/bin")
    add_custom_target(doroshell-bundle DEPENDS doroshell-screengrab-build doroshell-panel doroshell-desktop-build doroshell-input-build)
    add_custom_command(TARGET doroshell-bundle POST_BUILD
        COMMAND "${CMAKE_COMMAND}" -E make_directory "${bundle_bin}/../share/doroshell"
        COMMAND "${CMAKE_COMMAND}" -E copy_if_different "${CMAKE_SOURCE_DIR}/menu/start.svg"
            "${bundle_bin}/../share/doroshell/start.svg")
    if(EXISTS "${CMAKE_SOURCE_DIR}/assets/doro/start.png")
        add_custom_command(TARGET doroshell-bundle POST_BUILD COMMAND "${CMAKE_COMMAND}" -E
            copy_if_different "${CMAKE_SOURCE_DIR}/assets/doro/start.png" "${bundle_bin}/../share/doroshell/start.png")
    endif()
    add_custom_command(TARGET doroshell-bundle POST_BUILD
        COMMAND "${CMAKE_COMMAND}" "-DSOURCE=${PROJECT_SOURCE_DIR}" "-DCARGO_TARGET_DIR=${DOROSHELL_CARGO_TARGET_DIR}"
            "-DRUNTIME=${CMAKE_BINARY_DIR}/native/upstream/runtime" -P "${PROJECT_SOURCE_DIR}/native/maintenance/stage-rust.cmake"
        VERBATIM)
endif()
if(BUILD_TESTING)
    add_test(NAME rust-workspace COMMAND "${DOROSHELL_CARGO}" test --locked --workspace
        --manifest-path "${PROJECT_SOURCE_DIR}/rust/Cargo.toml" --target-dir "${DOROSHELL_CARGO_TARGET_DIR}")
endif()
if(BUILD_TESTING AND DOROSHELL_BUILD_LXQT_PANEL AND DOROSHELL_PRIVATE_XVFB)
    find_package(PkgConfig REQUIRED)
    pkg_check_modules(SESSION_XCB REQUIRED IMPORTED_TARGET xcb xcb-xfixes)
    add_executable(doro-session-login-test native/testing/session_login.cpp)
    target_link_libraries(doro-session-login-test PRIVATE Qt6::Core PkgConfig::SESSION_XCB)
    add_test(NAME native-lxqt-session-startup COMMAND doro-session-login-test "${DOROSHELL_PRIVATE_XVFB}" "${bundle_bin}")
endif()
