/* Excerpt of WpInitFlags from wireplumber-0.5/wp/wp.h, vendored so the flags this shell passes to
 * wp_init can be checked against their upstream values by a test that fails rather than skips.
 * Source: /usr/include/wireplumber-0.5/wp/wp.h (WirePlumber 0.5). Only the enum is reproduced;
 * the upstream copyright and licence below are kept as its terms require.
 *
 * WirePlumber
 *
 * Copyright © 2019 Collabora Ltd.
 *    @author George Kiagiadakis <george.kiagiadakis@collabora.com>
 *
 * SPDX-License-Identifier: MIT
 */

typedef enum {
  /*! Initialize PipeWire by calling pw_init() */
  WP_INIT_PIPEWIRE = (1<<0),
  /*! Initialize support for dynamic spa types.
   * See wp_spa_dynamic_type_init() */
  WP_INIT_SPA_TYPES = (1<<1),
  /*! Override PipeWire's logging system with WirePlumber's one */
  WP_INIT_SET_PW_LOG = (1<<2),
  /*! Set wp_log_writer_default() as GLib's default log writer function */
  WP_INIT_SET_GLIB_LOG = (1<<3),
  /*! Initialize all of the above */
  WP_INIT_ALL = 0xf,
} WpInitFlags;
