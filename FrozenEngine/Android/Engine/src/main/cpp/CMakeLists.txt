cmake_minimum_required(VERSION 3.16)
project(FrozenAndroid LANGUAGES C CXX)
set(FrozenShared OFF CACHE BOOL "" FORCE)
add_subdirectory(${CMAKE_CURRENT_SOURCE_DIR}/../../../../.. ${CMAKE_BINARY_DIR}/Frozen)
add_library(FrozenJni SHARED FrozenJni.cpp) # Одна библиотека: движок, Luau и мост к Kotlin
target_link_libraries(FrozenJni PRIVATE FrozenEngine)
target_link_options(FrozenJni PRIVATE -Wl,--gc-sections -Wl,--exclude-libs,ALL -Wl,-z,max-page-size=16384 $<$<NOT:$<CONFIG:Debug>>:-s>) # 16 КБ - требование Android 15; -s убирает отладочные имена: 51 МБ превращается в 3
set_target_properties(FrozenJni PROPERTIES OUTPUT_NAME FrozenEngine)
