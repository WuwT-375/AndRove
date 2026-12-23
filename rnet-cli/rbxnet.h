/* Public C ABI of the prebuilt rbxnet static library. The library is shipped
 * as a compiled, stripped per-platform archive (prebuilt/<triple>/); no readable
 * network source accompanies it. These are the only two exported symbols. */
#ifndef RBXNET_H
#define RBXNET_H

#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/* Run one allocation + transport probe. Returns a newly allocated,
 * NUL-terminated JSON C string; free it with rbx_net_free.
 *   place_id       numeric place id (used only when has_place != 0)
 *   has_place      0 = no place id supplied
 *   credential_file path to the credential file, or NULL
 *   seconds        probe duration (0 -> default 8)
 *   login          0 = handshake-only probe, non-zero = login-flight probe
 *   job_id         target job id string, or NULL
 */
char *rbx_net_run(uint64_t place_id, int has_place, const char *credential_file,
                  uint64_t seconds, int login, const char *job_id);

/* Free a string returned by rbx_net_run. */
void rbx_net_free(char *s);

#ifdef __cplusplus
}
#endif
#endif /* RBXNET_H */
