#include <stdio.h>
#include <string.h>
#include "include/secp256k1.h"
#include "include/secp256k1_ecdsa_adaptor.h"
static void hex(const unsigned char *b, size_t n) { size_t i; for (i = 0; i < n; i++) printf("%02x", b[i]); }
int main(void) {
    secp256k1_context *ctx = secp256k1_context_create(SECP256K1_CONTEXT_NONE);
    int i;
    printf("[");
    for (i = 1; i <= 24; i++) {
        unsigned char sk[32], dk[32], msg[32], aux[32], sig[162], sig_aux[162], pk33[33], ek33[33];
        secp256k1_pubkey pk, ek; size_t len = 33;
        memset(sk, i, 32); memset(dk, (unsigned char)(i * 7 + 1), 32); memset(msg, (unsigned char)(i + 100), 32); memset(aux, i ^ 0x5a, 32);
        if (i == 3) memset(msg, 0xff, 32);
        if (!secp256k1_ec_pubkey_create(ctx, &pk, sk) || !secp256k1_ec_pubkey_create(ctx, &ek, dk)) return 1;
        secp256k1_ec_pubkey_serialize(ctx, pk33, &len, &pk, SECP256K1_EC_COMPRESSED); len = 33;
        secp256k1_ec_pubkey_serialize(ctx, ek33, &len, &ek, SECP256K1_EC_COMPRESSED);
        if (!secp256k1_ecdsa_adaptor_encrypt(ctx, sig, sk, &ek, msg, NULL, NULL)) return 2;
        if (!secp256k1_ecdsa_adaptor_encrypt(ctx, sig_aux, sk, &ek, msg, NULL, aux)) return 3;
        if (!secp256k1_ecdsa_adaptor_verify(ctx, sig, &pk, msg, &ek)) return 4;
        printf("%s{\"sk\":\"", i > 1 ? "," : ""); hex(sk, 32); printf("\",\"dk\":\""); hex(dk, 32); printf("\",\"msg\":\""); hex(msg, 32);
        printf("\",\"aux\":\""); hex(aux, 32); printf("\",\"pk\":\""); hex(pk33, 33); printf("\",\"ek\":\""); hex(ek33, 33);
        printf("\",\"sig\":\""); hex(sig, 162); printf("\",\"sig_aux\":\""); hex(sig_aux, 162); printf("\"}\n");
    }
    printf("]\n");
    return 0;
}
