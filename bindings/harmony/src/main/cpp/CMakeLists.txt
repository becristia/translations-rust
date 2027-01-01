cmake_minimum_required(VERSION 3.16)
project(translations_ohos C)

set(CMAKE_C_STANDARD 11)
set(CMAKE_C_STANDARD_REQUIRED ON)

set(TR_INCLUDE_DIR "${CMAKE_CURRENT_SOURCE_DIR}/../../../../crates/translations-ffi/include")
if(NOT EXISTS "${TR_INCLUDE_DIR}/translations_engine.h")
    set(TR_INCLUDE_DIR "${CMAKE_CURRENT_SOURCE_DIR}/include")
endif()

set(TR_FFI_LIB_DIR "${CMAKE_CURRENT_SOURCE_DIR}/../../../libs/${OHOS_ARCH}")

add_library(translations_ohos SHARED napi_bridge.c)
target_include_directories(translations_ohos PRIVATE "${TR_INCLUDE_DIR}")
target_compile_options(translations_ohos PRIVATE -O2 -Wall -Wextra -Werror)
target_link_directories(translations_ohos PRIVATE "${TR_FFI_LIB_DIR}")
target_link_libraries(translations_ohos PUBLIC translations_ffi ace_napi.z qos pthread)
