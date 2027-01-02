# Builds the universal Logos Core module plugin (`lez_registry_module`) linked against `registry_ffi`.

cmake_minimum_required(VERSION 3.14)
project(LezRegistryModulePlugin LANGUAGES CXX)

if(DEFINED ENV{LOGOS_MODULE_BUILDER_ROOT})
    include($ENV{LOGOS_MODULE_BUILDER_ROOT}/cmake/LogosModule.cmake)
elseif(EXISTS "${CMAKE_CURRENT_SOURCE_DIR}/cmake/LogosModule.cmake")
    include(cmake/LogosModule.cmake)
else()
    message(FATAL_ERROR "LogosModule.cmake not found. Set LOGOS_MODULE_BUILDER_ROOT.")
endif()

file(READ "${CMAKE_CURRENT_SOURCE_DIR}/metadata.json" METADATA_JSON)
string(JSON MODULE_NAME GET ${METADATA_JSON} name)

logos_module(
    NAME ${MODULE_NAME}
    SOURCES
        src/registry_module_impl.h
        src/registry_module_impl.cpp
        src/registry_service.h
        src/registry_service.cpp
        src/registry_account_read.h
        src/registry_account_read.cpp
        src/registry_transaction.h
        src/registry_transaction.cpp
        src/registry_storage_helper.h
        src/registry_storage_helper.cpp
    EXTERNAL_LIBS
        registry_ffi
)
