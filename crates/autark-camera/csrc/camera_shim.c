/* A thin layer over GStreamer's camera pipeline: a device (or a test pattern) in, small mirrored RGBA pictures pulled out.
 * Everything is called from one thread, so Rust never sees a GStreamer object. */
#include <stdio.h>
#include <string.h>
#include <gst/gst.h>
#include <gst/app/gstappsink.h>
#include <gst/video/video.h>

struct camera {
    GstElement *pipe;
    GstElement *sink;
    GstBus *bus;
};

/* Opens `device` (a /dev/video node), or a test pattern when it is NULL or empty. The pictures are `width` pixels wide (the
 * height follows from the camera's shape: with the width and square pixels asked for, videoscale keeps the aspect), at most max_fps a second,
 * and mirrored left to right when mirror is set. The pipeline is playing when this returns; a camera that cannot be
 * opened says so on the bus, which camera_frame reads. */
struct camera *camera_new(const char *device, int mirror, int width, int max_fps, char *err, size_t errlen) {
    static int initialised;
    if (!initialised) {
        gst_init(NULL, NULL);
        initialised = 1;
    }
    char source[256];
    if (device && device[0]) {
        /* The device name goes into the description as a quoted property, so it is not parsed as more of it. */
        if (strchr(device, '"') || strchr(device, '\\')) {
            snprintf(err, errlen, "the device name has a quote in it");
            return NULL;
        }
        snprintf(source, sizeof source, "v4l2src device=\"%s\" ! decodebin", device);
    } else {
        snprintf(source, sizeof source,
                 "videotestsrc is-live=true pattern=ball ! video/x-raw,width=640,height=360,framerate=30/1");
    }
    char description[768];
    snprintf(description, sizeof description,
             "%s ! videoscale ! video/x-raw,width=%d,pixel-aspect-ratio=1/1 ! videoconvert ! %s ! video/x-raw,format=RGBA ! "
             "videorate max-rate=%d ! appsink name=sink max-buffers=2 drop=true sync=false",
             source, width, mirror ? "videoflip video-direction=horiz" : "identity", max_fps);
    GError *error = NULL;
    GstElement *pipe = gst_parse_launch(description, &error);
    if (!pipe) {
        snprintf(err, errlen, "%s", error ? error->message : "the camera pipeline could not be made");
        g_clear_error(&error);
        return NULL;
    }
    g_clear_error(&error);
    struct camera *c = g_new0(struct camera, 1);
    c->pipe = pipe;
    c->sink = gst_bin_get_by_name(GST_BIN(pipe), "sink");
    c->bus = gst_element_get_bus(pipe);
    gst_element_set_state(pipe, GST_STATE_PLAYING);
    return c;
}

/* The newest picture, copied packed (width * 4 bytes a row) into dst, waiting up to timeout_ms for one.
 * 1 a picture; 0 none yet; -1 dst is too small (the size is in w and h, and the picture is dropped, so the next fits);
 * 2 an error (its words in err); 3 the stream ended. */
int camera_frame(struct camera *c, unsigned char *dst, size_t cap, int *w, int *h, int timeout_ms, char *err,
                 size_t errlen) {
    GstMessage *msg = gst_bus_pop_filtered(c->bus, GST_MESSAGE_ERROR | GST_MESSAGE_EOS);
    if (msg) {
        int result = 3;
        if (GST_MESSAGE_TYPE(msg) == GST_MESSAGE_ERROR) {
            GError *error = NULL;
            gchar *debug = NULL;
            gst_message_parse_error(msg, &error, &debug);
            snprintf(err, errlen, "%s | %s", error ? error->message : "the camera failed", debug ? debug : "");
            g_clear_error(&error);
            g_free(debug);
            result = 2;
        }
        gst_message_unref(msg);
        return result;
    }
    GstSample *latest = gst_app_sink_try_pull_sample(GST_APP_SINK(c->sink), (GstClockTime)timeout_ms * GST_MSECOND);
    if (!latest) return 0;
    GstVideoInfo info;
    if (!gst_video_info_from_caps(&info, gst_sample_get_caps(latest))) {
        gst_sample_unref(latest);
        return 0;
    }
    int width = GST_VIDEO_INFO_WIDTH(&info), height = GST_VIDEO_INFO_HEIGHT(&info);
    *w = width;
    *h = height;
    if ((size_t)width * height * 4 > cap) {
        gst_sample_unref(latest);
        return -1;
    }
    GstVideoFrame frame;
    if (!gst_video_frame_map(&frame, &info, gst_sample_get_buffer(latest), GST_MAP_READ)) {
        gst_sample_unref(latest);
        return 0;
    }
    const unsigned char *src = GST_VIDEO_FRAME_PLANE_DATA(&frame, 0);
    int stride = GST_VIDEO_FRAME_PLANE_STRIDE(&frame, 0);
    for (int y = 0; y < height; y++) memcpy(dst + (size_t)y * width * 4, src + (size_t)y * stride, (size_t)width * 4);
    gst_video_frame_unmap(&frame);
    gst_sample_unref(latest);
    return 1;
}

void camera_free(struct camera *c) {
    if (!c) return;
    gst_element_set_state(c->pipe, GST_STATE_NULL);
    gst_object_unref(c->sink);
    gst_object_unref(c->bus);
    gst_object_unref(c->pipe);
    g_free(c);
}
