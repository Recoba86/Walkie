/* tinytranslate: zero-dependency on-device neural machine translation (TTPACK03).
 *
 * Modular pack format (uncompressed .ttpack; host unzips .ttpack.gz):
 *   1. core.ttpack         - downloaded ONCE for all languages, shareable across translators
 *   2. <lang>.ttpack       - downloaded ONCE per language (vocab + Q4 embeddings + emb_in_proj, reused by in & out)
 *   3. <src>_in.ttpack     - source private encoder layers + norms/LoRAs
 *   4. <tgt>_out.ttpack    - target private decoder layers + emb_out_proj + norms/LoRAs
 *
 * All functions accept NULL safely. Model loading streams one tensor at a time from disk so peak RAM stays minimal.
 */
#ifndef TINYTRANSLATE_H
#define TINYTRANSLATE_H
#include <stddef.h>
#include <stdint.h>
#ifdef __cplusplus
extern "C" {
#endif

typedef struct tinytranslate_core tinytranslate_core;
typedef struct tinytranslate_translator tinytranslate_translator;
typedef struct tinytranslate_stream tinytranslate_stream;

/* Library and TTPACK03 format version (3). */
uint32_t tinytranslate_version(void);

/* Load core.ttpack (once across all language pairs). NULL on failure, reason written to err. */
tinytranslate_core *tinytranslate_core_load(const uint8_t *data, size_t len, char *err, size_t err_len);
tinytranslate_core *tinytranslate_core_load_file(const char *path, char *err, size_t err_len);
void tinytranslate_core_free(tinytranslate_core *core);

/* Load a directed translator (<src>.ttpack + <src>_in.ttpack + <tgt>.ttpack + <tgt>_out.ttpack) sharing `core`.
 * `core` may be freed after all translators referencing it are created (internally Arc-refcounted). */
tinytranslate_translator *tinytranslate_load(const tinytranslate_core *core,
                                             const uint8_t *src_lang, size_t src_lang_len,
                                             const uint8_t *src_in, size_t src_in_len,
                                             const uint8_t *tgt_lang, size_t tgt_lang_len,
                                             const uint8_t *tgt_out, size_t tgt_out_len,
                                             char *err, size_t err_len);
tinytranslate_translator *tinytranslate_load_file(const tinytranslate_core *core,
                                                  const char *src_lang_path,
                                                  const char *src_in_path,
                                                  const char *tgt_lang_path,
                                                  const char *tgt_out_path,
                                                  char *err, size_t err_len);
void tinytranslate_free(tinytranslate_translator *tr);

/* Threading (exact same semantics and host parallel_for signature as tinyasr.h).
 * Android tip: pin the calling thread to big cores (cpu_capacity >= 90% max) before the first call. */
typedef void (*tinytranslate_task)(void *ctx, size_t i);
typedef void (*tinytranslate_parallel_for)(void *user, size_t n, tinytranslate_task task, void *ctx);
void tinytranslate_set_threads(tinytranslate_translator *tr, uint32_t threads);
void tinytranslate_set_parallel_for(tinytranslate_translator *tr,
                                    tinytranslate_parallel_for parallel_for,
                                    void *user, uint32_t threads);

/* Control bitmask flags (10-bit dec_ctrl_emb, 0 = Auto/Default): */
#define TINYTRANSLATE_CTRL_SPEAKER_FEMALE   (1u << 0)
#define TINYTRANSLATE_CTRL_INFORMAL         (1u << 1)
#define TINYTRANSLATE_CTRL_FORMAL           (1u << 2)
#define TINYTRANSLATE_CTRL_PLURAL_YOU       (1u << 3)
#define TINYTRANSLATE_CTRL_ADDRESSEE_FEMALE (1u << 4)
#define TINYTRANSLATE_CTRL_SPEAKER_MALE     (1u << 5)
#define TINYTRANSLATE_CTRL_ADDRESSEE_MALE   (1u << 6)
#define TINYTRANSLATE_CTRL_VARIANT_SHIFT    7u
#define TINYTRANSLATE_CTRL_VARIANT(id)      ((uint16_t)(((id) & 7u) << 7u))

/* Translate UTF-8 text (`text_len == 0` treats `text` as NUL-terminated).
 * With is_html=1, mark standalone links as <a href="123" /> and translatable labels
 * as <a href="123">text</a>. The host supplies the ID and resolves it on return.
 * Each chunk supports 16 standalone and 16 labeled links. Bare entities are ordinary text.
 * `beam`: 0 = default (4), 1 = greedy (fastest), 2 = fast beam, 4 = best quality batched beam.
 * Returns a newly allocated NUL-terminated UTF-8 string; caller frees with tinytranslate_string_free(). */
char *tinytranslate_translate(const tinytranslate_translator *tr,
                              const char *text, size_t text_len,
                              int is_html, uint32_t beam, uint16_t ctrl_mask,
                              size_t *out_len);
void tinytranslate_string_free(char *s);

/* Streaming translation (returns cumulative UTF-8 text per decode step / chunk until NULL).
 * With is_html=1, mark standalone links as <a href="123" /> and translatable labels
 * as <a href="123">text</a>. The host supplies the ID and resolves it on return.
 * Each chunk supports 16 standalone and 16 labeled links. Bare entities are ordinary text.
 * `beam`: 0 = default (4), 1 = greedy, 2..8 = live batched beam search. */
tinytranslate_stream *tinytranslate_stream_new(const tinytranslate_translator *tr,
                                               const char *text, size_t text_len,
                                               int is_html, uint32_t beam, uint16_t ctrl_mask);
const char *tinytranslate_stream_next(tinytranslate_stream *s);
void tinytranslate_stream_free(tinytranslate_stream *s);

#ifdef __cplusplus
}
#endif
#endif
