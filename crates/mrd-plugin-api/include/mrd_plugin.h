#ifndef MRD_PLUGIN_H
#define MRD_PLUGIN_H
#include <stddef.h>
#include <stdint.h>
#ifdef __cplusplus
extern "C" {
#endif

enum { MRD_ABI_V1 = 1, MRD_ENCODE = 1, MRD_DECODE = 2, MRD_RESIDENT = 4 };
/* Codec creation mode on an encode backend, with a 128 KiB access unit limit. */
enum { MRD_ENCODE_AGENT_CAPTURE = 0x10001 };
/* Additional roles reported by backend enumeration. Their function tables are
   internal to a matching official Rust build. */
enum { MRD_CAPTURE = 8, MRD_INPUT = 16, MRD_AUDIO = 32, MRD_HARDWARE_CODEC = 64, MRD_TRANSPORT = 128 };
enum { MRD_BGRA = 1, MRD_RGBA, MRD_RGB, MRD_NV12, MRD_I420, MRD_H264 };
enum { MRD_OK = 0, MRD_INVALID = -1, MRD_FAILED = -2, MRD_INCOMPATIBLE = -3 };

typedef struct {
    uint32_t role, width, height, fps, bitrate;
} mrd_codec_config;
typedef struct {
    uint32_t format, width, height, row_pitch, uv_pitch, keyframe;
    uint64_t timestamp_us;
    const uint8_t *data;
    size_t len;
} mrd_packet;

/* Calls on an instance are serialized. Input is borrowed until process returns.
   An output packet and its data are borrowed only until the emit callback returns.
   Returning nonzero from emit cancels the operation. No callbacks run after destroy. */
typedef int32_t (*mrd_emit)(void *user, const mrd_packet *packet);
typedef struct {
    uint32_t abi_major, struct_size, roles;
    int32_t (*create)(const mrd_codec_config *, void **out);
    int32_t (*process)(void *instance, const mrd_packet *, mrd_emit, void *user);
    void (*destroy)(void *instance);
} mrd_plugin_api_v1;
int32_t mrd_plugin_query_v1(uint32_t abi, size_t out_size, mrd_plugin_api_v1 *out);
typedef struct {
    uint32_t abi_major, struct_size;
    int32_t (*run)(const uint8_t catalog_sha256[32]);
} mrd_resident_api_v1;
int32_t mrd_resident_query_v1(uint32_t abi, size_t out_size, mrd_resident_api_v1 *out);

typedef int32_t (*mrd_bytes_callback)(void *context, const uint8_t *bytes, size_t len);
typedef struct {
    const char *image_dir;
    const uint8_t *envelope;
    size_t envelope_len;
    const uint8_t *public_key;
} mrd_pinned_catalog;
typedef struct {
    uint32_t abi_major, struct_size;
    int32_t (*open)(const mrd_pinned_catalog *, const uint8_t *options, size_t len,
                    const uint8_t store_key[32], void **host);
    int32_t (*request)(const void *host, const uint8_t *request, size_t len,
                       mrd_bytes_callback, void *context);
    int32_t (*close)(void *host);
} mrd_embedded_api_v1;
int32_t mrd_embedded_query_v1(uint32_t abi, size_t out_size, mrd_embedded_api_v1 *out);
#ifdef __cplusplus
}
#endif
#endif
