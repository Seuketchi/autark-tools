/* A thin layer over GStreamer's playbin: a URI in, decoded video frames pulled out as packed BGRx, sound played by
 * the default audio sink. Everything is pulled from one thread, so Rust never sees a GStreamer object.
 *
 * That thread doesn't poll: GStreamer's own threads say when there is something to pull (a picture whose time has come,
 * or one of the bus messages player_poll reports) by counting up an eventfd, which the main loop watches
 * (player_watch).
 * They never touch a sample; pictures are pulled, copied and freed on the main thread only, in player_frame. With
 * nothing playing and nothing said, nothing wakes. */
#include <errno.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <sys/eventfd.h>
#include <unistd.h>
#include <glib-unix.h>
#include <gst/gst.h>
#include <gst/app/gstappsink.h>
#include <gst/video/video.h>

/* The eventfd, shared by the player and each callback that writes to it; closed when the last of them lets go, so a
 * callback still running on a streaming thread during teardown never writes to a closed (or reused) descriptor. */
struct waker {
    gint refs;
    int fd;
};

static struct waker *waker_ref(struct waker *w) {
    g_atomic_int_inc(&w->refs);
    return w;
}

static void waker_unref(gpointer data) {
    struct waker *w = data;
    if (g_atomic_int_dec_and_test(&w->refs)) {
        close(w->fd);
        g_free(w);
    }
}

static void waker_wake(struct waker *w) {
    uint64_t one = 1;
    /* Non-blocking, and an eventfd's counter doesn't fill up in practice: nothing to do if it fails. */
    ssize_t written = write(w->fd, &one, sizeof one);
    (void)written;
}

static GstFlowReturn on_sample(GstAppSink *sink, gpointer data) {
    (void)sink;
    waker_wake(data);
    return GST_FLOW_OK;
}

/* Only what player_poll reports wakes the main loop; everything else the pipeline says is dropped here, so nothing
 * piles up on the bus while it sleeps. */
static GstBusSyncReply on_message(GstBus *bus, GstMessage *msg, gpointer data) {
    (void)bus;
    switch (GST_MESSAGE_TYPE(msg)) {
    case GST_MESSAGE_EOS:
    case GST_MESSAGE_ERROR:
    case GST_MESSAGE_ASYNC_DONE:
    case GST_MESSAGE_TAG:
        waker_wake(data);
        return GST_BUS_PASS;
    default:
        return GST_BUS_DROP;
    }
}

/* What the main loop calls when the eventfd is readable: the caller's function and its data, and how to let go of the
 * data. GLib lets go (`done`) only once the source is gone and no call of it is running, so the caller may free the
 * player from inside its own `woken`. */
struct watch {
    void (*woken)(void *);
    void *data;
    void (*done)(void *);
};

static gboolean on_readable(gint fd, GIOCondition condition, gpointer user_data) {
    (void)condition;
    struct watch *w = user_data;
    uint64_t count;
    /* The count back to zero before the caller pulls, so a wake after this one is not lost. */
    while (read(fd, &count, sizeof count) == sizeof count) {
    }
    w->woken(w->data);
    return G_SOURCE_CONTINUE;
}

static void watch_done(gpointer user_data) {
    struct watch *w = user_data;
    w->done(w->data);
    g_free(w);
}

struct player {
    GstElement *pipe;
    GstElement *sink;
    GstBus *bus;
    struct waker *waker;
    /* The main loop's source on the eventfd, 0 until player_watch. */
    guint watch;
    /* A picture that didn't fit the caller's buffer, kept (owned here) for the call that comes back with room. */
    GstSample *pending;
    /* The frame shown after a seek or the first one arrives as a preroll sample, which isn't queued like the rest. */
    int want_preroll;
    /* What the streams said about themselves (title, artist, cover...), merged; NULL until a TAG message. */
    GstTagList *tags;
};

struct player *player_new(const char *uri, char *err, size_t errlen) {
    static int initialised;
    if (!initialised) {
        gst_init(NULL, NULL);
        initialised = 1;
    }
    GError *error = NULL;
    GstElement *video = gst_parse_bin_from_description(
        "videoconvert ! video/x-raw,format=BGRx ! appsink name=vsink max-buffers=2 drop=true sync=true", TRUE, &error);
    if (!video) {
        snprintf(err, errlen, "%s", error ? error->message : "no video sink");
        g_clear_error(&error);
        return NULL;
    }
    GstElement *pipe = gst_element_factory_make("playbin", "playbin");
    if (!pipe) {
        snprintf(err, errlen, "GStreamer has no playbin");
        gst_object_unref(video);
        return NULL;
    }
    int fd = eventfd(0, EFD_NONBLOCK | EFD_CLOEXEC);
    if (fd < 0) {
        snprintf(err, errlen, "no eventfd: %s", strerror(errno));
        gst_object_unref(video);
        gst_object_unref(pipe);
        return NULL;
    }
    g_object_set(pipe, "uri", uri, "video-sink", video, NULL);
    struct player *p = g_new0(struct player, 1);
    p->pipe = pipe;
    p->sink = gst_bin_get_by_name(GST_BIN(video), "vsink");
    p->bus = gst_element_get_bus(pipe);
    p->waker = g_new0(struct waker, 1);
    p->waker->refs = 1;
    p->waker->fd = fd;
    p->want_preroll = 1;
    /* Each holds the waker until GStreamer lets go of the callback (replaced, or its object finalised). */
    GstAppSinkCallbacks callbacks = {0};
    /* A preroll picture (the first, or one after a seek) is announced by ASYNC_DONE on the bus, which wakes too. */
    callbacks.new_sample = on_sample;
    gst_app_sink_set_callbacks(GST_APP_SINK(p->sink), &callbacks, waker_ref(p->waker), waker_unref);
    gst_bus_set_sync_handler(p->bus, on_message, waker_ref(p->waker), waker_unref);
    /* Paused first: the duration and the first picture are there before anything plays. */
    gst_element_set_state(pipe, GST_STATE_PAUSED);
    return p;
}

/* Calls woken(data) from the default main loop whenever there may be something to pull: a picture, or a message for
 * player_poll. done(data) is called once nothing will call woken again, after player_free. */
void player_watch(struct player *p, void (*woken)(void *), void *data, void (*done)(void *)) {
    struct watch *w = g_new0(struct watch, 1);
    w->woken = woken;
    w->data = data;
    w->done = done;
    p->watch = g_unix_fd_add_full(G_PRIORITY_DEFAULT, p->waker->fd, G_IO_IN, on_readable, w, watch_done);
}

void player_play(struct player *p, int playing) {
    gst_element_set_state(p->pipe, playing ? GST_STATE_PLAYING : GST_STATE_PAUSED);
}

/* 0 nothing, 1 end of stream, 2 error (text in err), 3 ready: prerolled, so the duration is known, 4 tags: the streams
 * said more about themselves (player_tag, player_cover). */
int player_poll(struct player *p, char *err, size_t errlen) {
    GstMessage *msg = gst_bus_pop_filtered(
        p->bus, GST_MESSAGE_EOS | GST_MESSAGE_ERROR | GST_MESSAGE_ASYNC_DONE | GST_MESSAGE_TAG);
    if (!msg) return 0;
    int result = 0;
    switch (GST_MESSAGE_TYPE(msg)) {
    case GST_MESSAGE_EOS:
        result = 1;
        break;
    case GST_MESSAGE_ERROR: {
        GError *error = NULL;
        gst_message_parse_error(msg, &error, NULL);
        snprintf(err, errlen, "%s", error ? error->message : "playback failed");
        g_clear_error(&error);
        result = 2;
        break;
    }
    case GST_MESSAGE_ASYNC_DONE:
        result = 3;
        break;
    case GST_MESSAGE_TAG: {
        GstTagList *tags = NULL;
        gst_message_parse_tag(msg, &tags);
        if (tags) {
            if (p->tags) {
                GstTagList *merged = gst_tag_list_merge(p->tags, tags, GST_TAG_MERGE_KEEP);
                gst_tag_list_unref(p->tags);
                p->tags = merged;
            } else {
                p->tags = gst_tag_list_ref(tags);
            }
            gst_tag_list_unref(tags);
        }
        result = 4;
        break;
    }
    default:
        break;
    }
    gst_message_unref(msg);
    return result;
}

long long player_position_ms(struct player *p) {
    gint64 value;
    return gst_element_query_position(p->pipe, GST_FORMAT_TIME, &value) ? value / GST_MSECOND : -1;
}

long long player_duration_ms(struct player *p) {
    gint64 value;
    return gst_element_query_duration(p->pipe, GST_FORMAT_TIME, &value) ? value / GST_MSECOND : -1;
}

/* A text tag such as "title" or "artist" into buf; 1 when there is one. */
int player_tag(struct player *p, const char *name, char *buf, size_t len) {
    gchar *value = NULL;
    if (!p->tags || !gst_tag_list_get_string(p->tags, name, &value) || !value) return 0;
    snprintf(buf, len, "%s", value);
    g_free(value);
    return 1;
}

/* The cover picture's bytes (as stored: JPEG, PNG...) copied into dst. Its size, which is more than cap when dst is too
 * small (nothing is copied then), or 0 when there is none. */
size_t player_cover(struct player *p, unsigned char *dst, size_t cap) {
    if (!p->tags) return 0;
    GstSample *sample = NULL;
    if (!gst_tag_list_get_sample(p->tags, GST_TAG_IMAGE, &sample) &&
        !gst_tag_list_get_sample(p->tags, GST_TAG_PREVIEW_IMAGE, &sample))
        return 0;
    GstBuffer *buffer = gst_sample_get_buffer(sample);
    size_t size = buffer ? gst_buffer_get_size(buffer) : 0;
    if (size && size <= cap) gst_buffer_extract(buffer, 0, dst, size);
    gst_sample_unref(sample);
    return size;
}

/* How many video streams it has; 0 for sound alone. Known once ready. */
int player_video_streams(struct player *p) {
    gint count = 0;
    g_object_get(p->pipe, "n-video", &count, NULL);
    return count;
}

void player_seek_ms(struct player *p, long long ms) {
    if (ms < 0) ms = 0;
    gst_element_seek_simple(p->pipe, GST_FORMAT_TIME, GST_SEEK_FLAG_FLUSH | GST_SEEK_FLAG_KEY_UNIT, ms * GST_MSECOND);
    p->want_preroll = 1;
}

void player_volume(struct player *p, double volume, int mute) {
    g_object_set(p->pipe, "volume", volume, "mute", mute ? TRUE : FALSE, NULL);
}

/* The newest picture, copied packed (width * 4 bytes a row) into dst. 1 when there is one, 0 when not, and -1 when dst
 * is too small, with the size in w and h: the picture is kept, and the next call, with room, takes it. Each sample is
 * freed once: here once copied or replaced by a newer one, or in player_free if it is still pending. */
int player_frame(struct player *p, unsigned char *dst, size_t cap, int *w, int *h) {
    GstSample *latest = p->pending, *next;
    p->pending = NULL;
    /* The preroll first: pulling from the queue takes the caps and segment events off it, and with them the preroll
     * buffer. A newer picture in the queue then takes its place. */
    if (!latest && p->want_preroll) {
        latest = gst_app_sink_try_pull_preroll(GST_APP_SINK(p->sink), 0);
        if (latest) p->want_preroll = 0;
    }
    while ((next = gst_app_sink_try_pull_sample(GST_APP_SINK(p->sink), 0))) {
        if (latest) gst_sample_unref(latest);
        latest = next;
    }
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
        p->pending = latest;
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

/* Stops watching the eventfd, stops every streaming thread (setting NULL waits for them), takes the callbacks away, and
 * lets go of everything. The eventfd is closed once the last callback's reference goes. */
void player_free(struct player *p) {
    if (!p) return;
    /* Nothing reads the eventfd from here on; run inside the watch's own call, GLib finishes that call first. */
    if (p->watch) g_source_remove(p->watch);
    gst_element_set_state(p->pipe, GST_STATE_NULL);
    GstAppSinkCallbacks none = {0};
    gst_app_sink_set_callbacks(GST_APP_SINK(p->sink), &none, NULL, NULL);
    gst_bus_set_sync_handler(p->bus, NULL, NULL, NULL);
    if (p->pending) gst_sample_unref(p->pending);
    if (p->tags) gst_tag_list_unref(p->tags);
    gst_object_unref(p->sink);
    gst_object_unref(p->bus);
    gst_object_unref(p->pipe);
    waker_unref(p->waker);
    g_free(p);
}
