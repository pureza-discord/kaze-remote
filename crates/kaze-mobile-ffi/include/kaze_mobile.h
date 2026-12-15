#ifndef KAZE_MOBILE_H
#define KAZE_MOBILE_H

#include <stdint.h>
#include <stddef.h>

#ifdef __cplusplus
extern "C" {
#endif

const char* kaze_mobile_version(void);
char* kaze_mobile_generate_code(void);
char* kaze_mobile_parse_deeplink_code(const char* uri_utf8);
size_t kaze_mobile_encode_touch_abs(
    uint64_t seq,
    uint64_t client_ts_us,
    uint16_t x_norm,
    uint16_t y_norm,
    uint8_t* out_buf,
    size_t out_cap
);
void kaze_mobile_free_string(char* ptr);

#ifdef __cplusplus
}
#endif

#endif /* KAZE_MOBILE_H */
