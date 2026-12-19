// SPDX-License-Identifier: Apache-2.0
// Only the emulator calls this hook. A Python callback on every translated
// block would dominate a full game replay.
#include <stdint.h>
#include <unicorn/unicorn.h>

struct bucket {
    uint64_t visits;
    uint64_t words;
};

// The final bucket counts any block that cannot represent complete ARM words.
void arm_block(uc_engine *uc, uint64_t address, uint32_t size, void *data) {
    (void)uc;
    struct bucket *buckets = data;
    const uint64_t offset = address - AOT_BASE;
    if (!size || ((size | offset) & 3) || offset >= AOT_SIZE || size > AOT_SIZE - offset) {
        buckets[AOT_SIZE / 4].visits++;
        return;
    }
    struct bucket *b = &buckets[offset / 4];
    b->visits++;
    b->words += size / 4;
}
