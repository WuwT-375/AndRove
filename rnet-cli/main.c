/* rnet — standalone network tool (thin wrapper).
 *
 * All logic lives in the prebuilt rbxnet archive; this file only parses the
 * command line and prints the JSON the library returns.
 *
 * Build (see CMakeLists.txt / the CI workflow):
 *   cc -O2 main.c -o rnet prebuilt/<triple>/librbxnet.a <system libs>
 */
#include "rbxnet.h"

#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static void usage(void) {
    fprintf(stderr,
            "usage: rnet --place-id <id> --credential-file <path> "
            "[--seconds N] [--login] [--job-id <id>]\n");
    exit(2);
}

int main(int argc, char **argv) {
    unsigned long long place_id = 0;
    int has_place = 0;
    const char *credential = NULL;
    unsigned long long seconds = 8;
    int login = 0;
    const char *job_id = NULL;

    for (int i = 1; i < argc; i++) {
        if (strcmp(argv[i], "--place-id") == 0 && i + 1 < argc) {
            place_id = strtoull(argv[++i], NULL, 10);
            has_place = 1;
        } else if (strcmp(argv[i], "--credential-file") == 0 && i + 1 < argc) {
            credential = argv[++i];
        } else if (strcmp(argv[i], "--seconds") == 0 && i + 1 < argc) {
            seconds = strtoull(argv[++i], NULL, 10);
        } else if (strcmp(argv[i], "--job-id") == 0 && i + 1 < argc) {
            job_id = argv[++i];
        } else if (strcmp(argv[i], "--login") == 0) {
            login = 1;
        } else {
            usage();
        }
    }

    char *out = rbx_net_run((uint64_t)place_id, has_place, credential,
                            (uint64_t)seconds, login, job_id);
    if (!out) {
        fprintf(stderr, "rnet: internal error\n");
        return 1;
    }
    printf("%s\n", out);
    int failed = (strstr(out, "\"ok\":false") != NULL) ? 1 : 0;
    rbx_net_free(out);
    return failed;
}
