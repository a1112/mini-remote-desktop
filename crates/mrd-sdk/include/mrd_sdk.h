#ifndef MRD_SDK_H
#define MRD_SDK_H
#include "mrd_plugin.h"
#ifdef __cplusplus
extern "C" {
#endif
typedef struct mrd_kernel mrd_kernel;
typedef struct mrd_codec mrd_codec;
/* Pass an independently trusted 32-byte publisher key and a UTF-8 catalogue directory.
   Each kernel pins its catalogue until closed. A codec retains its library.
   Callers serialize operations on each handle and must release each handle exactly once. */
uint32_t mrd_sdk_abi_version(void);
int32_t mrd_sdk_open(const char *catalog_dir, const uint8_t publisher_key[32], mrd_kernel **out);
void mrd_sdk_close(mrd_kernel *);
int32_t mrd_sdk_create_codec(mrd_kernel *, const char *backend, const mrd_codec_config *, mrd_codec **out);
int32_t mrd_sdk_process(mrd_codec *, const mrd_packet *, mrd_emit, void *);
void mrd_sdk_destroy_codec(mrd_codec *);
int32_t mrd_sdk_backends(mrd_kernel *, mrd_bytes_callback, void *);

typedef struct mrd_host mrd_host;
/* options is UTF-8 JSON with data_directory (absolute, private), device_name,
   optional discovery_port, broadcast and probe_endpoints. Omitting the port disables LAN.
   The caller protects the store key for the lifetime of the persisted identity.
   Supply a different private directory for each concurrently running host. */
int32_t mrd_sdk_host_open(mrd_kernel *, const uint8_t *options, size_t len,
                          const uint8_t store_key[32], mrd_host **out);
/* Uses the tagged mrd-ipc JSON request/response schema. Supported operations include
   ListDevices, ListLanPairingCandidates, ApproveLanPairing, RequestRemoteSession,
   GetRemoteSession, RespondToConsent, SubscribeSessionEvents and StopSession.
   Present the actual user's decision before sending RespondToConsent. Other commands
   return a typed error. MRD_OK means the callback received a response.
   Requests may run concurrently. The callback borrows bytes only during this call. */
int32_t mrd_sdk_host_request(const mrd_host *, const uint8_t *request, size_t len,
                             mrd_bytes_callback, void *);
/* Wait for outstanding requests, then close exactly once. */
int32_t mrd_sdk_host_close(mrd_host *);
#ifdef __cplusplus
}
#endif
#endif
