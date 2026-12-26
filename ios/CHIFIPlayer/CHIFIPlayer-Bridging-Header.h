#pragma once

#include <stdbool.h>
#include <stdint.h>

char *chifi_connect(const char *host, const char *share, const char *user, const char *password, const char *root);
void chifi_remember_source(const char *host, const char *share, const char *user, const char *password, const char *root);
char *chifi_list(const char *path);
char *chifi_scan(const char *folder);
char *chifi_refresh_folder(const char *folder, const char *host, const char *share);
bool chifi_scan_progress(uint32_t *folders, uint32_t *tracks, uint32_t *skipped);
void chifi_scan_cancel(void);
char *chifi_library(void);
char *chifi_restore_library(const char *json);
char *chifi_prepare(uint32_t index);
char *chifi_play(uint32_t index);
char *chifi_play_queue(const uint32_t *indexes, uint32_t count, uint32_t start);
void chifi_set_shuffle(bool enabled);
void chifi_set_repeat(uint32_t mode);
char *chifi_cover(void);
char *chifi_queue(void);
char *chifi_queue_play_next(uint32_t index);
char *chifi_queue_append(uint32_t index);
char *chifi_queue_remove(uint32_t pos);
void chifi_queue_clear(void);
char *chifi_remove_tracks(const uint32_t *indexes, uint32_t count);
char *chifi_update_tracks_meta(const uint32_t *indexes, uint32_t count, const char *title, const char *artist, const char *album);
char *chifi_read_text(const char *path);
void chifi_set_sleep_end_track(bool enabled);
void chifi_pause(void);
void chifi_resume(void);
void chifi_stop(void);
char *chifi_next(void);
char *chifi_previous(void);
char *chifi_seek(double secs);
char *chifi_status(void);
char *chifi_lyrics(void);
void chifi_refresh_tags(void);
void chifi_set_volume(float volume);
void chifi_set_eq(bool enabled, const float *gains);
void chifi_set_replaygain(bool enabled);
void chifi_set_follow_source_rate(bool follow);
uint32_t chifi_ensure_output(uint32_t preferred_rate);
void chifi_render(float *out, uint32_t frames);
void chifi_string_free(char *ptr);
