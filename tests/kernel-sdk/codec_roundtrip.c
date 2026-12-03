#include "mrd_sdk.h"
#include <assert.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

typedef struct { mrd_codec *decoder; unsigned decoded; } fixture;
static int32_t decoded(void *context, const mrd_packet *frame) {
    fixture *run = context;
    assert(frame->format == MRD_I420 && frame->width == 64 && frame->height == 64);
    assert(frame->len == 64 * 64 * 3 / 2 && frame->timestamp_us == 12345);
    /* White and black bars survive the encode/decode round trip. */
    assert(frame->data[8] > 180 && frame->data[48] < 55);
    run->decoded++;
    return MRD_OK;
}
static int32_t encoded(void *context, const mrd_packet *unit) {
    fixture *run = context;
    assert(unit->format == MRD_H264 && unit->len > 0);
    return mrd_sdk_process(run->decoder,unit,decoded,run);
}
int main(int argc, char **argv) {
    assert(argc == 3 && mrd_sdk_abi_version() == MRD_ABI_V1);
    FILE *key_file = fopen(argv[2], "rb");
    assert(key_file);
    uint8_t key[32];
    for (unsigned i=0;i<32;i++) {
        unsigned value;
        assert(fscanf(key_file,"%2x",&value) == 1);
        key[i]=(uint8_t)value;
    }
    fclose(key_file);
    mrd_kernel *kernel = NULL;
    assert(mrd_sdk_open(argv[1],key,&kernel) == MRD_OK);
    mrd_codec *encoder=NULL;
    fixture run={0};
    mrd_codec_config config={MRD_ENCODE,64,64,30,300000};
    assert(mrd_sdk_create_codec(kernel,"openh264",&config,&encoder) == MRD_OK);
    config.role=MRD_DECODE;
    assert(mrd_sdk_create_codec(kernel,"openh264",&config,&run.decoder) == MRD_OK);
    mrd_sdk_close(kernel);
    uint8_t pixels[64*64*3];
    for (unsigned i=0; i<64*64; i++) memset(pixels + 3*i, i%64 < 32 ? 255 : 0, 3);
    mrd_packet frame={MRD_RGB,64,64,0,0,1,12345,pixels,sizeof(pixels)};
    assert(mrd_sdk_process(encoder,&frame,encoded,&run) == MRD_OK);
    assert(run.decoded == 1);
    mrd_sdk_destroy_codec(run.decoder);
    mrd_sdk_destroy_codec(encoder);
    puts("C SDK: signed backend encoded and decoded the test pattern");
    return 0;
}
