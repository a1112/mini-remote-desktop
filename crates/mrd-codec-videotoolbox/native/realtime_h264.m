#import <Foundation/Foundation.h>
#import <VideoToolbox/VideoToolbox.h>

// The handler retains this mailbox. If the caller times out, a late callback still
// owns its buffer and cannot write through a caller's stack or into the next frame.
@interface MRDVTFrameReply : NSObject {
@public
    dispatch_semaphore_t ready;
    CFTypeRef output;
    OSStatus status;
    CMTime timestamp;
}
@end
@implementation MRDVTFrameReply
- (instancetype)init {
    if ((self = [super init])) ready = dispatch_semaphore_create(0);
    return self;
}
- (void)dealloc { if (output) CFRelease(output); }
@end

enum { MRDCallbackTimeout = -77101, MRDNoOutput = -77102, MRDHardwareRequired = -77103, MRDEncoderDropped = -77104 };

static OSStatus await_frame(MRDVTFrameReply *reply, int64_t *pts) {
    if (dispatch_semaphore_wait(reply->ready, dispatch_time(DISPATCH_TIME_NOW, NSEC_PER_SEC)))
        return MRDCallbackTimeout;
    if (reply->status) return reply->status;
    if (!reply->output || !CMTIME_IS_NUMERIC(reply->timestamp) || reply->timestamp.epoch != 0)
        return MRDNoOutput;
    *pts = CMTimeConvertScale(reply->timestamp, 1000000, kCMTimeRoundingMethod_Default).value;
    return 0;
}

static OSStatus require_hardware(VTSessionRef session, CFStringRef key) {
    CFTypeRef hardware = NULL;
    OSStatus status = VTSessionCopyProperty(session, key, NULL, &hardware);
    if (!status && (!hardware || !CFEqual(hardware, kCFBooleanTrue))) status = MRDHardwareRequired;
    if (hardware) CFRelease(hardware);
    return status;
}

static NSDictionary *pixel_attributes(void) {
    return @{(__bridge NSString *)kCVPixelBufferPixelFormatTypeKey: @(kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange),
             (__bridge NSString *)kCVPixelBufferIOSurfacePropertiesKey: @{}};
}

OSStatus mrd_vt_open_rt_encoder(int32_t width, int32_t height, uint32_t fps, uint32_t bitrate,
                                int32_t *proof, VTCompressionSessionRef *out) {
    @autoreleasepool {
        if (@available(macOS 11.3, *)) {
            VTCompressionSessionRef session = NULL;
            // With RequireHardware set, VTCompressionSessionCreate fails if it cannot
            // allocate hardware. Some low-latency encoders omit the optional query.
            NSDictionary *spec = @{(__bridge NSString *)kVTVideoEncoderSpecification_RequireHardwareAcceleratedVideoEncoder: @YES,
                                   (__bridge NSString *)kVTVideoEncoderSpecification_EnableLowLatencyRateControl: @YES};
            OSStatus status = VTCompressionSessionCreate(NULL, width, height, kCMVideoCodecType_H264,
                (__bridge CFDictionaryRef)spec, (__bridge CFDictionaryRef)pixel_attributes(), NULL, NULL, NULL, &session);
            if (status) return status;
            NSDictionary *properties = @{
                (__bridge NSString *)kVTCompressionPropertyKey_RealTime: @YES,
                (__bridge NSString *)kVTCompressionPropertyKey_AllowFrameReordering: @NO,
                (__bridge NSString *)kVTCompressionPropertyKey_AverageBitRate: @(bitrate),
                (__bridge NSString *)kVTCompressionPropertyKey_ExpectedFrameRate: @(fps)
            };
            status = VTSessionSetProperties(session, (__bridge CFDictionaryRef)properties);
            if (!status) status = VTCompressionSessionPrepareToEncodeFrames(session);
            if (!status) {
                status = require_hardware(session, kVTCompressionPropertyKey_UsingHardwareAcceleratedVideoEncoder);
                if (!status) *proof = 1;
                else if (status == kVTPropertyNotSupportedErr) { *proof = 2; status = 0; }
            }
            if (status) {
                VTCompressionSessionInvalidate(session);
                CFRelease(session);
                return status;
            }
            *out = session;
            return 0;
        }
        return MRDHardwareRequired;
    }
}

OSStatus mrd_vt_rt_input_buffer(VTCompressionSessionRef session, CVPixelBufferRef *out) {
    CVPixelBufferPoolRef pool = VTCompressionSessionGetPixelBufferPool(session);
    return pool ? CVPixelBufferPoolCreatePixelBuffer(NULL, pool, out) : kCVReturnInvalidPixelBufferAttributes;
}

OSStatus mrd_vt_rt_encode(VTCompressionSessionRef session, CVPixelBufferRef pixels, int64_t pts,
                          uint32_t fps, bool force, int64_t *actual_pts, CMSampleBufferRef *out) {
    @autoreleasepool {
        MRDVTFrameReply *reply = [MRDVTFrameReply new];
        NSDictionary *options = force ? @{(__bridge NSString *)kVTEncodeFrameOptionKey_ForceKeyFrame: @YES} : nil;
        OSStatus status = VTCompressionSessionEncodeFrameWithOutputHandler(session, pixels,
            CMTimeMake(pts, 1000000), CMTimeMake(1, fps), (__bridge CFDictionaryRef)options, NULL,
            ^(OSStatus code, VTEncodeInfoFlags flags, CMSampleBufferRef sample) {
                reply->status = !code && (flags & kVTEncodeInfo_FrameDropped) ? MRDEncoderDropped : code;
                if (sample && !code && !(flags & kVTEncodeInfo_FrameDropped)) {
                    reply->output = CFRetain(sample);
                    reply->timestamp = CMSampleBufferGetPresentationTimeStamp(sample);
                }
                dispatch_semaphore_signal(reply->ready);
            });
        if (status) return status;
        status = await_frame(reply, actual_pts);
        if (!status) *out = (CMSampleBufferRef)CFRetain(reply->output);
        return status;
    }
}

void mrd_vt_close_rt_encoder(VTCompressionSessionRef session) {
    VTCompressionSessionInvalidate(session);
    CFRelease(session);
}

OSStatus mrd_vt_open_rt_decoder(CMVideoFormatDescriptionRef format, int32_t width, int32_t height,
                                VTDecompressionSessionRef *out) {
    @autoreleasepool {
        CMVideoDimensions dimensions = CMVideoFormatDescriptionGetDimensions(format);
        if (dimensions.width != width || dimensions.height != height) return kVTParameterErr;
        NSDictionary *spec = @{(__bridge NSString *)kVTVideoDecoderSpecification_RequireHardwareAcceleratedVideoDecoder: @YES};
        VTDecompressionSessionRef session = NULL;
        OSStatus status = VTDecompressionSessionCreate(NULL, format, (__bridge CFDictionaryRef)spec,
            (__bridge CFDictionaryRef)pixel_attributes(), NULL, &session);
        if (status) return status;
        status = require_hardware(session, kVTDecompressionPropertyKey_UsingHardwareAcceleratedVideoDecoder);
        if (status) {
            VTDecompressionSessionInvalidate(session);
            CFRelease(session);
            return status;
        }
        *out = session;
        return 0;
    }
}

OSStatus mrd_vt_rt_decode(VTDecompressionSessionRef session, CMVideoFormatDescriptionRef format,
                          const uint8_t *bytes, size_t size, int64_t pts, int64_t *actual_pts,
                          CVPixelBufferRef *out) {
    @autoreleasepool {
        CMBlockBufferRef block = NULL;
        OSStatus status = CMBlockBufferCreateWithMemoryBlock(NULL, NULL, size, kCFAllocatorDefault,
            NULL, 0, size, 0, &block);
        if (status) return status;
        status = CMBlockBufferReplaceDataBytes(bytes, block, 0, size);
        CMSampleTimingInfo timing = {kCMTimeInvalid, CMTimeMake(pts, 1000000), kCMTimeInvalid};
        CMSampleBufferRef sample = NULL;
        if (!status) status = CMSampleBufferCreateReady(NULL, block, format, 1, 1, &timing, 1, &size, &sample);
        CFRelease(block);
        if (status) return status;
        MRDVTFrameReply *reply = [MRDVTFrameReply new];
        status = VTDecompressionSessionDecodeFrameWithOutputHandler(session, sample,
            kVTDecodeFrame_EnableAsynchronousDecompression, NULL,
            ^(OSStatus code, VTDecodeInfoFlags flags, CVImageBufferRef image, CMTime timestamp, CMTime duration) {
                (void)duration;
                reply->status = code;
                if (image && !code && !(flags & kVTDecodeInfo_FrameDropped)) {
                    reply->output = CFRetain(image);
                    reply->timestamp = timestamp;
                }
                dispatch_semaphore_signal(reply->ready);
            });
        CFRelease(sample);
        if (status) return status;
        status = await_frame(reply, actual_pts);
        if (!status) *out = (CVPixelBufferRef)CFRetain(reply->output);
        return status;
    }
}

void mrd_vt_close_rt_decoder(VTDecompressionSessionRef session) {
    VTDecompressionSessionInvalidate(session);
    CFRelease(session);
}
