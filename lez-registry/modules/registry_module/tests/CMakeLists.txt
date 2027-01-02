# Builds the unit test suite for `lez_registry_module` helper and service components linked against `registry_ffi`.

cmake_minimum_required(VERSION 3.14)
project(LezRegistryModuleTests LANGUAGES CXX)

include(LogosTest)

logos_test(
    NAME registry_module_helper_tests
    MODULE_SOURCES
        ../src/registry_account_read.cpp
        ../src/registry_transaction.cpp
        ../src/registry_storage_helper.cpp
        ../src/registry_service.cpp
    TEST_SOURCES
        main.cpp
        registry_account_read_test.cpp
        registry_transaction_test.cpp
        registry_storage_helper_test.cpp
        registry_service_test.cpp
    EXTRA_INCLUDES
        ../src
    EXTERNAL_LIBS
        registry_ffi
)
