#pragma once

#include <stdbool.h>
#include <stdint.h>

char *chifi_connect(const char *host, const char *share, const char *user, const char *password, const char *root);
char *chifi_list(const char *path);
char *chifi_scan(const char *folder);
char *chifi_library(void);
char *chifi_prepare(uint32_t index);
char *chifi_play(uint32_t index);
void chifi_pause(void);
void chifi_resume(void);
bool chifi_is_playing(void);
void chifi_stop(void);
char *chifi_next(void);
char *chifi_previous(void);
char *chifi_seek(double secs);
char *chifi_status(void);
char *chifi_lyrics(void);
char *chifi_parse_lrc(const char *text);
void chifi_set_volume(float volume);
void chifi_set_eq(bool enabled, const float *gains);
void chifi_set_replaygain(bool enabled);
void chifi_set_follow_source_rate(bool follow);
uint32_t chifi_ensure_output(uint32_t preferred_rate);
uint32_t chifi_set_output_rate(uint32_t rate);
uint32_t chifi_set_output_rate_deferred(uint32_t rate);
uint32_t chifi_requested_output_rate(bool usb_audio, uint32_t source_pcm_rate, uint32_t session_rate, bool follow_source, uint32_t fixed_rate, uint32_t max_rate);
void chifi_render(float *out, uint32_t frames);
void chifi_string_free(char *ptr);
