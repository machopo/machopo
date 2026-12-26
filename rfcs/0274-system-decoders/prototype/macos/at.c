// Decodes AAC (ADTS) with AudioToolbox, in one of machopo's sandboxes:
//
//     clang -O2 -o at at.c -framework AudioToolbox -framework CoreFoundation -lsandbox
//     ./at <file.aac> <lc|he|hev2> <rate> <channels> <none|profile.sb> [warm|warm-lc]
//
// The profile is the text `crates/shell/src/renderer_sandbox.rs` or
// `gpu_sandbox.rs` applies, copied to a file. `warm` makes a converter and
// drops it before going into the sandbox; `warm-lc` makes one for stereo LC,
// whatever the file is.
#include <AudioToolbox/AudioToolbox.h>
#include <mach/mach_time.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

int sandbox_init_with_parameters(const char *, uint64_t, const char *const[], char **);

static unsigned char *data;
static size_t size, at;
static AudioStreamPacketDescription description;

// The next ADTS frame, without its header.
static OSStatus next(AudioConverterRef converter, UInt32 *packets, AudioBufferList *buffers,
                     AudioStreamPacketDescription **descriptions, void *user) {
    *packets = 0;
    if (at + 7 > size) return noErr;
    unsigned char *p = data + at;
    size_t length = ((p[3] & 3) << 11) | (p[4] << 3) | (p[5] >> 5);
    size_t header = (p[1] & 1) ? 7 : 9;
    if (length <= header || at + length > size) return noErr;
    buffers->mBuffers[0].mData = p + header;
    buffers->mBuffers[0].mDataByteSize = (UInt32)(length - header);
    buffers->mBuffers[0].mNumberChannels = 0;
    description = (AudioStreamPacketDescription){0, 0, (UInt32)(length - header)};
    if (descriptions) *descriptions = &description;
    *packets = 1;
    at += length;
    return noErr;
}

static char *read_all(const char *path, size_t *length) {
    FILE *file = fopen(path, "rb");
    if (!file) {
        perror(path);
        exit(2);
    }
    fseek(file, 0, SEEK_END);
    *length = ftell(file);
    rewind(file);
    char *bytes = calloc(1, *length + 1);
    fread(bytes, 1, *length, file);
    fclose(file);
    return bytes;
}

static double ms(void) {
    mach_timebase_info_data_t base;
    mach_timebase_info(&base);
    return mach_absolute_time() * (double)base.numer / base.denom / 1e6;
}

int main(int argc, char **argv) {
    if (argc < 6) return 2;
    int he = !strcmp(argv[2], "he"), hev2 = !strcmp(argv[2], "hev2");
    double rate = atof(argv[3]);
    UInt32 channels = atoi(argv[4]);
    size_t length;
    data = (unsigned char *)read_all(argv[1], &size);
    char *profile = strcmp(argv[5], "none") ? read_all(argv[5], &length) : NULL;

    AudioStreamBasicDescription in = {
        .mSampleRate = rate,
        .mFormatID = hev2 ? kAudioFormatMPEG4AAC_HE_V2 : he ? kAudioFormatMPEG4AAC_HE : kAudioFormatMPEG4AAC,
        .mFramesPerPacket = he || hev2 ? 2048 : 1024,
        .mChannelsPerFrame = channels,
    };
    AudioStreamBasicDescription out = {
        .mSampleRate = rate,
        .mFormatID = kAudioFormatLinearPCM,
        .mFormatFlags = kAudioFormatFlagIsFloat | kAudioFormatFlagIsPacked,
        .mBytesPerPacket = 4 * channels,
        .mFramesPerPacket = 1,
        .mBytesPerFrame = 4 * channels,
        .mChannelsPerFrame = channels,
        .mBitsPerChannel = 32,
    };
    AudioConverterRef converter;
    if (argc > 6) {
        AudioStreamBasicDescription from = in, to = out;
        if (!strcmp(argv[6], "warm-lc")) {
            from.mFormatID = kAudioFormatMPEG4AAC;
            from.mFramesPerPacket = 1024;
            from.mChannelsPerFrame = to.mChannelsPerFrame = 2;
            to.mBytesPerPacket = to.mBytesPerFrame = 8;
        }
        if (!AudioConverterNew(&from, &to, &converter)) AudioConverterDispose(converter);
    }
    if (profile) {
        char pid[16], *error = NULL;
        snprintf(pid, sizeof pid, "%d", getppid());
        const char *parameters[] = {"BROWSER_PID", pid, NULL};
        if (sandbox_init_with_parameters(profile, 0, parameters, &error)) {
            printf("sandbox: %s\n", error);
            return 2;
        }
    }

    double start = ms();
    OSStatus status = AudioConverterNew(&in, &out, &converter);
    double made = ms();
    if (status) {
        printf("no converter: %d\n", (int)status);
        return 1;
    }
    static float pcm[4096 * 8];
    double frames = 0, energy = 0;
    for (;;) {
        UInt32 want = 4096;
        AudioBufferList buffers = {1, {{channels, sizeof pcm, pcm}}};
        status = AudioConverterFillComplexBuffer(converter, next, NULL, &want, &buffers, NULL);
        if (status || !want) break;
        for (UInt32 i = 0; i < want * channels; i++) energy += pcm[i] * pcm[i];
        frames += want;
    }
    printf("%.1f s in %.1f ms (made in %.1f ms), status %d, mean energy %.5f\n", frames / rate, ms() - made,
           made - start, (int)status, energy / (frames * channels));
    return 0;
}
