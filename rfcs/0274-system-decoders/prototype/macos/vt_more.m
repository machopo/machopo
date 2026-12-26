// What VideoToolbox's software decoder does with what a page may give it.
//
//     clang -fobjc-arc -O1 -o more more.m -framework AVFoundation -framework VideoToolbox \
//         -framework CoreMedia -framework CoreVideo -framework Foundation
//     ./more plain <file.mp4> <out.nv12>     each picture as it is, uncropped sizes too
//     ./more break <file.mp4> <rounds>       packets with random bytes changed
//     ./more many <file.mp4> <sessions>      as many at a time, and what memory they take
//
// Never the GPU's decoder.
#import <AVFoundation/AVFoundation.h>
#import <VideoToolbox/VideoToolbox.h>
#include <stdio.h>
static CMFormatDescriptionRef format;
static NSArray *samples(const char *path) {
  AVURLAsset *asset = [AVURLAsset assetWithURL:[NSURL fileURLWithPath:@(path)]];
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
  AVAssetTrack *track = [asset tracksWithMediaType:AVMediaTypeVideo].firstObject;
  AVAssetReader *reader = [AVAssetReader assetReaderWithAsset:asset error:nil];
  AVAssetReaderTrackOutput *output = [AVAssetReaderTrackOutput assetReaderTrackOutputWithTrack:track outputSettings:nil];
  [reader addOutput:output]; [reader startReading];
  NSMutableArray *all = [NSMutableArray array]; CMSampleBufferRef s;
  while ((s = [output copyNextSampleBuffer])) { if (CMSampleBufferGetNumSamples(s)) { [all addObject:(__bridge id)s]; if (!format) format = (CMFormatDescriptionRef)CFRetain(CMSampleBufferGetFormatDescription(s)); } CFRelease(s); }
  return all;
}
static VTDecompressionSessionRef session(OSStatus *e) {
  NSDictionary *spec = @{(id)kVTVideoDecoderSpecification_EnableHardwareAcceleratedVideoDecoder: @NO};
  NSDictionary *images = @{(id)kCVPixelBufferPixelFormatTypeKey: @(kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange), (id)kCVPixelBufferIOSurfacePropertiesKey: @{}, (id)kCVPixelBufferMetalCompatibilityKey: @YES};
  VTDecompressionSessionRef made = NULL;
  *e = VTDecompressionSessionCreate(NULL, format, (__bridge CFDictionaryRef)spec, (__bridge CFDictionaryRef)images, NULL, &made);
  return made;
}
static CMSampleBufferRef with(CMSampleBufferRef old, NSData *data) {
  CMBlockBufferRef block; CMSampleBufferRef made; size_t size = data.length; CMSampleTimingInfo t; CMSampleBufferGetSampleTimingInfo(old, 0, &t);
  CMBlockBufferCreateWithMemoryBlock(NULL, NULL, size, NULL, NULL, 0, size, kCMBlockBufferAssureMemoryNowFlag, &block);
  CMBlockBufferReplaceDataBytes(data.bytes, block, 0, size);
  CMSampleBufferCreateReady(NULL, block, format, 1, 1, &t, 1, &size, &made); CFRelease(block); return made;
}
static NSData *bytes(CMSampleBufferRef s) { CMBlockBufferRef b = CMSampleBufferGetDataBuffer(s); NSMutableData *d = [NSMutableData dataWithLength:CMBlockBufferGetDataLength(b)]; CMBlockBufferCopyDataBytes(b, 0, d.length, d.mutableBytes); return d; }
static OSStatus decode(VTDecompressionSessionRef s, CMSampleBufferRef one, VTDecodeFrameFlags flags, void (^then)(OSStatus, CVImageBufferRef, CMTime)) {
  return VTDecompressionSessionDecodeFrameWithOutputHandler(s, one, flags, NULL, ^(OSStatus st, VTDecodeInfoFlags i, CVImageBufferRef image, CMTime pts, CMTime d) { then(st, image, pts); });
}
static double now(void) { return CFAbsoluteTimeGetCurrent(); }
static void memory(const char *what) { printf("%s: ", what); fflush(stdout); system("ps -axo pid,rss,command | grep '[V]TDecoderXPCService' | awk '{printf \"pid %s %d MB; \", $1, $2/1024} END {print \"\"}'"); }
int main(int argc, char **argv) { @autoreleasepool {
  setvbuf(stdout, NULL, _IOLBF, 0);
  NSArray *all = samples(argv[2]); OSStatus e; double t0 = now();
  if (!all.count) { printf("no packets\n"); return 1; }
  if (!strcmp(argv[1], "plain")) {
    VTDecompressionSessionRef s = session(&e); if (e) { printf("create %d\n", (int)e); return 2; }
    NSMutableArray *frames = [NSMutableArray array]; __block int errors = 0; __block OSStatus last = 0;
    for (id one in all) { OSStatus r = decode(s, (__bridge CMSampleBufferRef)one, 0, ^(OSStatus st, CVImageBufferRef image, CMTime pts) { if (st || !image) { errors++; last = st; } else @synchronized(frames) { [frames addObject:@[@(CMTimeGetSeconds(pts)), (__bridge id)image]]; } }); if (r) { errors++; last = r; } }
    VTDecompressionSessionWaitForAsynchronousFrames(s);
    [frames sortUsingComparator:^(NSArray *a, NSArray *b) { return [a[0] compare:b[0]]; }];
    FILE *out = fopen(argv[3], "wb"); size_t w = 0, h = 0;
    for (NSArray *a in frames) { CVPixelBufferRef p = (__bridge CVPixelBufferRef)a[1]; w = CVPixelBufferGetWidth(p); h = CVPixelBufferGetHeight(p); CVPixelBufferLockBaseAddress(p, 1);
      for (int n = 0; n < 2; n++) { uint8_t *at = CVPixelBufferGetBaseAddressOfPlane(p, n); size_t stride = CVPixelBufferGetBytesPerRowOfPlane(p, n); for (size_t y = 0; y < (n ? (h + 1) / 2 : h); y++) fwrite(at + y * stride, 1, (w + n) / (n + 1) * (n + 1), out); }
      CVPixelBufferUnlockBaseAddress(p, 1); }
    fclose(out); printf("packets %lu pictures %lu errors %d (%d) %zux%zu %.0f ms\n", (unsigned long)all.count, (unsigned long)frames.count, errors, (int)last, w, h, (now() - t0) * 1e3);
  } else if (!strcmp(argv[1], "break")) {
    int rounds = atoi(argv[3]); srandom(argc > 4 ? atoi(argv[4]) : 1); NSMutableDictionary *codes = [NSMutableDictionary dictionary]; double most = 0; int fine = 0, after = 0;
    for (int round = 0; round < rounds; round++) { @autoreleasepool {
      VTDecompressionSessionRef s = session(&e); if (e) { printf("round %d: create %d\n", round, (int)e); return 2; }
      NSUInteger at = random() % all.count, count = MIN(all.count, at + 6); double t = now();
      dispatch_semaphore_t done = dispatch_semaphore_create(0); __block int bad = 0, good = 0; int sent = 0;
      for (NSUInteger i = 0; i < count; i++) {
        CMSampleBufferRef one = (CMSampleBufferRef)CFRetain((__bridge CFTypeRef)all[i]);
        if (i == at) { NSMutableData *d = [bytes(one) mutableCopy]; uint8_t *p = d.mutableBytes; int n = 1 + random() % 8; size_t from = round % 2 ? 0 : 5;
          if (d.length > from) for (int k = 0; k < n; k++) p[from + random() % (d.length - from)] = random();
          if (random() % 4 == 0 && d.length > 8) d.length = 1 + random() % d.length;
          CFRelease(one); one = with((__bridge CMSampleBufferRef)all[i], d); }
        OSStatus r = decode(s, one, kVTDecodeFrame_EnableAsynchronousDecompression, ^(OSStatus st, CVImageBufferRef image, CMTime pts) { @synchronized(codes) { if (st || !image) { bad++; NSNumber *k = @(st); codes[k] = @([codes[k] intValue] + 1); } else good++; } dispatch_semaphore_signal(done); });
        if (r) { @synchronized(codes) { bad++; NSNumber *k = @(r); codes[k] = @([codes[k] intValue] + 1); } } else sent++;
        CFRelease(one);
      }
      for (int i = 0; i < sent; i++) if (dispatch_semaphore_wait(done, dispatch_time(DISPATCH_TIME_NOW, 12 * NSEC_PER_SEC))) { printf("round %d: no answer (packet %lu)\n", round, (unsigned long)at); break; }
      most = MAX(most, now() - t); if (!bad) fine++; else after += good > (int)at;
      VTDecompressionSessionInvalidate(s); CFRelease(s); } }
    printf("rounds %d: no error in %d, went on after an error in %d, errors %s, longest %.0f ms, all %.0f s\n", rounds, fine, after, codes.description.UTF8String, most * 1e3, now() - t0); memory("after");
  } else {
    int n = atoi(argv[3]); VTDecompressionSessionRef s[64]; memory("before"); __block int errors = 0, good = 0;
    for (int i = 0; i < n; i++) { s[i] = session(&e); if (e) { printf("%d: create %d\n", i, (int)e); return 2; } }
    printf("made %d in %.0f ms\n", n, (now() - t0) * 1e3); double t = now(); NSUInteger packets = MIN(all.count, 60);
    for (NSUInteger k = 0; k < packets; k++) { for (int i = 0; i < n; i++) if (decode(s[i], (__bridge CMSampleBufferRef)all[k], kVTDecodeFrame_EnableAsynchronousDecompression, ^(OSStatus st, CVImageBufferRef image, CMTime pts) { @synchronized(all) { if (st || !image) errors++; else good++; } })) errors++;
      if (k == packets / 2) memory("midway"); }
    for (int i = 0; i < n; i++) VTDecompressionSessionWaitForAsynchronousFrames(s[i]);
    memory("at the end"); printf("%d at a time: %d pictures, %d errors, %.0f ms, %.1f ms a picture\n", n, good, errors, (now() - t) * 1e3, (now() - t) * 1e3 / good);
  }
} return 0; }
