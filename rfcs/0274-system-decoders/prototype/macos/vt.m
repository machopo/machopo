// Decodes the video of an MP4 with VideoToolbox, by its software decoder or the
// GPU's, in one of machopo's sandboxes or none, and writes the pictures as NV12:
//
//     clang -fobjc-arc -O1 -o vt vt.m -framework AVFoundation -framework VideoToolbox \
//         -framework CoreMedia -framework CoreVideo -framework Foundation -lsandbox
//     ./vt <file.mp4> <sw|hw|any> <out.nv12> [profile.sb]
//     ffmpeg -i <file.mp4> -map 0:v -fps_mode passthrough -pix_fmt nv12 -f rawvideo <reference>
//
// A video cropped at its left or top comes out shifted: the system crops in the
// wrong place, which the product works around (`viz_platform`) and this doesn't.
#import <AVFoundation/AVFoundation.h>
#import <VideoToolbox/VideoToolbox.h>
#include <stdio.h>
int sandbox_init_with_parameters(const char *, uint64_t, const char *const[], char **);
static NSMutableArray *frames; static int errors;
int main(int argc, char **argv) { @autoreleasepool {
  NSURL *url = [NSURL fileURLWithPath:@(argv[1])];
  AVURLAsset *asset = [AVURLAsset assetWithURL:url];
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
  AVAssetTrack *track = [asset tracksWithMediaType:AVMediaTypeVideo].firstObject;
  AVAssetReader *reader = [AVAssetReader assetReaderWithAsset:asset error:nil];
  AVAssetReaderTrackOutput *output = [AVAssetReaderTrackOutput assetReaderTrackOutputWithTrack:track outputSettings:nil];
  [reader addOutput:output]; [reader startReading];
  NSMutableArray *samples = [NSMutableArray array]; CMSampleBufferRef s;
  while ((s = [output copyNextSampleBuffer])) { if (CMSampleBufferGetNumSamples(s)) [samples addObject:(__bridge id)s]; CFRelease(s); }
  FILE *out = fopen(argv[3], "wb");
  if (argc > 4) {
    NSString *profile = [NSString stringWithContentsOfFile:@(argv[4]) encoding:NSUTF8StringEncoding error:nil];
    const char *parameters[] = {"BROWSER_PID", "1", NULL}; char *why = NULL;
    if (sandbox_init_with_parameters(profile.UTF8String, 0, parameters, &why)) { printf("sandbox: %s\n", why); return 1; }
  }
  frames = [NSMutableArray array];
  CMFormatDescriptionRef format = CMSampleBufferGetFormatDescription((__bridge CMSampleBufferRef)samples[0]);
  NSDictionary *spec = !strcmp(argv[2], "sw") ? @{(id)kVTVideoDecoderSpecification_EnableHardwareAcceleratedVideoDecoder: @NO}
    : !strcmp(argv[2], "hw") ? @{(id)kVTVideoDecoderSpecification_RequireHardwareAcceleratedVideoDecoder: @YES} : @{};
  NSDictionary *images = @{(id)kCVPixelBufferPixelFormatTypeKey: @(kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange), (id)kCVPixelBufferIOSurfacePropertiesKey: @{}, (id)kCVPixelBufferMetalCompatibilityKey: @YES};
  VTDecompressionSessionRef session = NULL; double t0 = CFAbsoluteTimeGetCurrent();
  OSStatus e = VTDecompressionSessionCreate(NULL, format, (__bridge CFDictionaryRef)spec, (__bridge CFDictionaryRef)images, NULL, &session);
  if (e) { printf("create %d\n", (int)e); return 2; }
  double t1 = CFAbsoluteTimeGetCurrent(); CFTypeRef is = NULL;
  VTSessionCopyProperty(session, kVTDecompressionPropertyKey_UsingHardwareAcceleratedVideoDecoder, NULL, &is);
  for (id o in samples) {
    VTDecodeInfoFlags f;
    e = VTDecompressionSessionDecodeFrameWithOutputHandler(session, (__bridge CMSampleBufferRef)o, 0, &f, ^(OSStatus st, VTDecodeInfoFlags i, CVImageBufferRef image, CMTime pts, CMTime d) {
      if (st || !image) { errors++; return; } [frames addObject:@[@(CMTimeGetSeconds(pts)), (__bridge id)image]]; });
    if (e) errors++;
  }
  VTDecompressionSessionWaitForAsynchronousFrames(session); double t2 = CFAbsoluteTimeGetCurrent();
  [frames sortUsingComparator:^(NSArray *a, NSArray *b) { return [a[0] compare:b[0]]; }];
  size_t w = 0, h = 0; int surfaces = 0;
  for (NSArray *a in frames) { CVPixelBufferRef p = (__bridge CVPixelBufferRef)a[1]; surfaces += CVPixelBufferGetIOSurface(p) != NULL;
    CGRect clean = CVImageBufferGetCleanRect(p); w = clean.size.width; h = clean.size.height; size_t cx = clean.origin.x, cy = CVPixelBufferGetHeight(p) - h - (size_t)clean.origin.y; if (a == frames[0]) printf("clean origin %.1f,%.1f of %zux%zu\n", clean.origin.x, clean.origin.y, CVPixelBufferGetWidth(p), CVPixelBufferGetHeight(p));
    CVPixelBufferLockBaseAddress(p, 1);
    for (int n = 0; n < 2; n++) { uint8_t *at = CVPixelBufferGetBaseAddressOfPlane(p, n); size_t stride = CVPixelBufferGetBytesPerRowOfPlane(p, n);
      for (size_t y = 0; y < (n ? (h + 1) / 2 : h); y++) fwrite(at + (y + (n ? cy / 2 : cy)) * stride + cx / 2 * 2, 1, n ? (w + 1) / 2 * 2 : w, out); }
    CVPixelBufferUnlockBaseAddress(p, 1); }
  fclose(out);
  printf("%s hardware=%s packets=%lu frames=%lu errors=%d surfaces=%d %zux%zu create=%.1fms decode=%.1fms\n", argv[2], is == kCFBooleanTrue ? "yes" : "no", (unsigned long)samples.count, (unsigned long)frames.count, errors, surfaces, w, h, (t1 - t0) * 1e3, (t2 - t1) * 1e3);
} return 0; }
