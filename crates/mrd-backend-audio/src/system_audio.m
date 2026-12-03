#import <AudioToolbox/AudioToolbox.h>
#import <CoreMedia/CoreMedia.h>
#import <Foundation/Foundation.h>
#import <ScreenCaptureKit/ScreenCaptureKit.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>

typedef void (*MRDAudioSamples)(void *context, const float *first, const float *second, size_t frames);

API_AVAILABLE(macos(13.0))
@interface MRDSystemAudioOutput : NSObject <SCStreamOutput>
@property(nonatomic, strong) dispatch_queue_t queue;
@property(nonatomic, strong) SCStream *stream;
@property(nonatomic, assign) MRDAudioSamples onSamples;
@property(nonatomic, assign) void *context;
@property(nonatomic, assign) uint32_t sampleRate;
@end

@implementation MRDSystemAudioOutput
- (void)stream:(SCStream *)stream
    didOutputSampleBuffer:(CMSampleBufferRef)sample
    ofType:(SCStreamOutputType)type {
    if (type != SCStreamOutputTypeAudio || self.onSamples == NULL) {
        return;
    }
    CMFormatDescriptionRef description = CMSampleBufferGetFormatDescription(sample);
    if (description == NULL) {
        return;
    }
    const AudioStreamBasicDescription *format = CMAudioFormatDescriptionGetStreamBasicDescription(description);
    CMItemCount frames = CMSampleBufferGetNumSamples(sample);
    if (format == NULL || format->mFormatID != kAudioFormatLinearPCM ||
        format->mSampleRate != self.sampleRate || format->mChannelsPerFrame != 2 ||
        format->mBitsPerChannel != 32 || !(format->mFormatFlags & kAudioFormatFlagIsFloat) ||
        (format->mFormatFlags & kAudioFormatFlagIsBigEndian) || frames <= 0 ||
        frames > self.sampleRate) {
        return;
    }

    // ScreenCaptureKit returns either two planar channels or one interleaved buffer.
    struct {
        UInt32 count;
        AudioBuffer buffers[2];
    } storage;
    _Static_assert(offsetof(__typeof__(storage), buffers) == offsetof(AudioBufferList, mBuffers),
                   "AudioBufferList prefix mismatch");
    CMBlockBufferRef block = NULL;
    OSStatus status = CMSampleBufferGetAudioBufferListWithRetainedBlockBuffer(
        sample, NULL, (AudioBufferList *)&storage, sizeof(storage), NULL, NULL,
        kCMSampleBufferFlag_AudioBufferList_Assure16ByteAlignment, &block);
    if (status == noErr) {
        AudioBuffer *first = &storage.buffers[0];
        AudioBuffer *second = &storage.buffers[1];
        size_t bytes = (size_t)frames * sizeof(float);
        if (storage.count == 2 && first->mNumberChannels == 1 && second->mNumberChannels == 1 &&
            first->mData != NULL && second->mData != NULL &&
            first->mDataByteSize >= bytes && second->mDataByteSize >= bytes) {
            self.onSamples(self.context, first->mData, second->mData, (size_t)frames);
        } else if (storage.count == 1 && first->mNumberChannels == 2 && first->mData != NULL &&
                   first->mDataByteSize >= bytes * 2) {
            self.onSamples(self.context, first->mData, NULL, (size_t)frames);
        }
    }
    if (block != NULL) {
        CFRelease(block);
    }
}
@end

static void detach_output(MRDSystemAudioOutput *output) API_AVAILABLE(macos(13.0)) {
    // A queued or concurrent frame can only use the Rust context before this barrier.
    dispatch_sync(output.queue, ^{
        output.onSamples = NULL;
        output.context = NULL;
    });
    SCStream *stream = output.stream;
    output.stream = nil;
    [stream removeStreamOutput:output type:SCStreamOutputTypeAudio error:NULL];
    [stream stopCaptureWithCompletionHandler:nil];
}

static void report(char *buffer, size_t capacity, const char *failure, NSError *error) {
    if (error == nil) {
        snprintf(buffer, capacity, "%s", failure);
    } else {
        snprintf(buffer, capacity, "%s: %s", failure, error.localizedDescription.UTF8String);
    }
}

void *mrd_system_audio_start(MRDAudioSamples on_samples, void *context, uint32_t sample_rate,
                             char *error_buffer, size_t error_capacity) {
    @autoreleasepool {
        if (@available(macOS 13.0, *)) {
            dispatch_time_t timeout = dispatch_time(DISPATCH_TIME_NOW, 8 * NSEC_PER_SEC);
            dispatch_semaphore_t enumerated = dispatch_semaphore_create(0);
            __block SCShareableContent *content = nil;
            __block NSError *content_error = nil;
            [SCShareableContent getShareableContentWithCompletionHandler:^(
                SCShareableContent *result, NSError *error) {
                content = result;
                content_error = error;
                dispatch_semaphore_signal(enumerated);
            }];
            if (dispatch_semaphore_wait(enumerated, timeout) != 0) {
                report(error_buffer, error_capacity, "system audio source enumeration timed out", nil);
                return NULL;
            }
            if (content == nil) {
                report(error_buffer, error_capacity, "Screen Recording permission is required for system audio", content_error);
                return NULL;
            }
            SCDisplay *display = content.displays.firstObject;
            if (display == nil) {
                report(error_buffer, error_capacity, "no desktop display for audio capture", nil);
                return NULL;
            }
            SCContentFilter *filter = [[SCContentFilter alloc] initWithDisplay:display excludingWindows:@[]];
            SCStreamConfiguration *config = [SCStreamConfiguration new];
            config.width = 2;
            config.height = 2;
            config.minimumFrameInterval = CMTimeMake(1, 1);
            config.capturesAudio = YES;
            config.sampleRate = sample_rate;
            config.channelCount = 2;
            config.excludesCurrentProcessAudio = YES;

            MRDSystemAudioOutput *output = [MRDSystemAudioOutput new];
            output.queue = dispatch_queue_create("com.a1112.rdesk.system-audio", DISPATCH_QUEUE_SERIAL);
            output.context = context;
            output.onSamples = on_samples;
            output.sampleRate = sample_rate;
            output.stream = [[SCStream alloc] initWithFilter:filter configuration:config delegate:nil];
            NSError *handler_error = nil;
            if (![output.stream addStreamOutput:output type:SCStreamOutputTypeAudio
                              sampleHandlerQueue:output.queue error:&handler_error]) {
                report(error_buffer, error_capacity, "cannot register system audio callback", handler_error);
                return NULL;
            }
            dispatch_semaphore_t started = dispatch_semaphore_create(0);
            __block NSError *start_error = nil;
            [output.stream startCaptureWithCompletionHandler:^(NSError *error) {
                start_error = error;
                dispatch_semaphore_signal(started);
            }];
            if (dispatch_semaphore_wait(started, timeout) != 0) {
                detach_output(output);
                report(error_buffer, error_capacity, "system audio capture startup timed out", nil);
                return NULL;
            }
            if (start_error != nil) {
                detach_output(output);
                report(error_buffer, error_capacity, "start system audio", start_error);
                return NULL;
            }
            return (__bridge_retained void *)output;
        }
        report(error_buffer, error_capacity, "system audio capture requires macOS 13 or later", nil);
        return NULL;
    }
}

void mrd_system_audio_stop(void *handle) {
    @autoreleasepool {
        if (@available(macOS 13.0, *)) {
            MRDSystemAudioOutput *output = (__bridge_transfer MRDSystemAudioOutput *)handle;
            detach_output(output);
        }
    }
}
