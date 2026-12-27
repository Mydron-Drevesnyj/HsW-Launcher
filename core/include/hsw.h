#pragma once
#include <stdint.h>
#include <stdbool.h>

#ifdef __cplusplus
extern "C" {
#endif
// Returns the probe signature by value. Zero indicates failure.
uint32_t hsw_probe(void);
// UTF-8 JSON. Input borrowed for the call. Release each result once with hsw_free.
char *hsw_settings(const char *request);
void hsw_free(char *result);
typedef int32_t (*hsw_native_auth)(int32_t, const uint8_t *, uintptr_t, uint8_t *, uintptr_t);
void hsw_auth_platform(hsw_native_auth platform);
bool hsw_auth_begin(void);
char *hsw_auth(const char *root, const char *operation);
void hsw_session(const char *root, uint64_t mb);
char *hsw_report(void);
bool hsw_begin(void);
void hsw_cancel(void);
char *hsw_prepare(const char *root, int32_t operation, void (*progress)(const char *, int32_t));
#ifdef __cplusplus
}
#endif
