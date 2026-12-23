# Public build of `rnet`: links the thin C wrapper against the committed,
# prebuilt, stripped rbxnet archive. The archive is fully self-contained, so no
# other toolchain or dependency is needed here.
#
#   cmake -B build -DRBXNET_TRIPLE=x86_64-unknown-linux-gnu -DCMAKE_BUILD_TYPE=Release
#   cmake --build build --config Release
cmake_minimum_required(VERSION 3.16)
project(rnet C)

set(CMAKE_C_STANDARD 11)

if(NOT RBXNET_TRIPLE)
  message(FATAL_ERROR "set -DRBXNET_TRIPLE=<target triple> (a prebuilt/<triple>/ dir must exist)")
endif()

set(_pre "${CMAKE_CURRENT_SOURCE_DIR}/prebuilt/${RBXNET_TRIPLE}")
if(MSVC)
  set(_lib "${_pre}/rbxnet.lib")
else()
  set(_lib "${_pre}/librbxnet.a")
endif()
if(NOT EXISTS "${_lib}")
  message(FATAL_ERROR "prebuilt archive not found: ${_lib}")
endif()

add_executable(rnet main.c)
target_include_directories(rnet PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}")
target_link_libraries(rnet PRIVATE "${_lib}")

# System libraries the bundled archive needs at final link, per platform.
if(WIN32)
  target_link_libraries(rnet PRIVATE
    ws2_32 crypt32 advapi32 user32 gdi32 bcrypt userenv ntdll secur32)
elseif(APPLE)
  # libSystem covers pthread/dl; the rest are pulled by the bundled archive.
  target_link_libraries(rnet PRIVATE "-framework CoreFoundation" "-framework Security")
elseif(ANDROID OR RBXNET_TRIPLE MATCHES "android")
  # bionic: pthread and dl are part of libc (no separate -lpthread); liblog is
  # available for any logging the bundled archive pulls in.
  target_link_libraries(rnet PRIVATE m log)
else()
  target_link_libraries(rnet PRIVATE pthread dl m)
endif()
