#include <png.h>
#include <setjmp.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

typedef int (*rhyven_png_row_callback)(void *context, uint32_t width,
    uint32_t height, uint32_t row, uint32_t x_start, uint32_t x_step,
    const uint8_t *pixels);

struct memory_reader {
    const uint8_t *bytes;
    size_t length;
    size_t offset;
};

static void read_from_memory(png_structp png, png_bytep destination,
    png_size_t length) {
    struct memory_reader *reader = png_get_io_ptr(png);
    if (length > reader->length - reader->offset) {
        png_error(png, "PNG data ended unexpectedly");
    }
    memcpy(destination, reader->bytes + reader->offset, length);
    reader->offset += length;
}

int rhyven_png_read_rows(const uint8_t *bytes, size_t length,
    size_t max_row_bytes, uint64_t max_pixels,
    rhyven_png_row_callback callback, void *context) {
    png_structp png = NULL;
    png_infop info = NULL;
    uint8_t *volatile row = NULL;
    int result = 0;
    struct memory_reader reader = {bytes, length, 0};

    if (bytes == NULL || length == 0 || callback == NULL) {
        return 0;
    }
    png = png_create_read_struct(PNG_LIBPNG_VER_STRING, NULL, NULL, NULL);
    if (png == NULL) {
        return 0;
    }
    info = png_create_info_struct(png);
    if (info == NULL) {
        png_destroy_read_struct(&png, NULL, NULL);
        return 0;
    }
    if (setjmp(png_jmpbuf(png)) != 0) {
        goto cleanup;
    }

    png_set_read_fn(png, &reader, read_from_memory);
    png_read_info(png, info);
    png_uint_32 width = png_get_image_width(png, info);
    png_uint_32 height = png_get_image_height(png, info);
    if (width == 0 || height == 0 ||
        (uint64_t)height > max_pixels / (uint64_t)width) {
        goto cleanup;
    }

    int color_type = png_get_color_type(png, info);
    int bit_depth = png_get_bit_depth(png, info);
    if (bit_depth == 16) {
        png_set_strip_16(png);
    }
    if (color_type == PNG_COLOR_TYPE_PALETTE) {
        png_set_palette_to_rgb(png);
    }
    if (color_type == PNG_COLOR_TYPE_GRAY && bit_depth < 8) {
        png_set_expand_gray_1_2_4_to_8(png);
    }
    if (png_get_valid(png, info, PNG_INFO_tRNS) != 0) {
        png_set_tRNS_to_alpha(png);
    }
    if ((color_type & PNG_COLOR_MASK_COLOR) == 0) {
        png_set_gray_to_rgb(png);
    }
    if ((color_type & PNG_COLOR_MASK_ALPHA) == 0 &&
        png_get_valid(png, info, PNG_INFO_tRNS) == 0) {
        png_set_filler(png, 0xff, PNG_FILLER_AFTER);
    }
    int passes = png_set_interlace_handling(png);
    png_read_update_info(png, info);

    png_size_t row_bytes = png_get_rowbytes(png, info);
    if ((uint64_t)width > max_row_bytes / 4 ||
        row_bytes != (png_size_t)width * 4 || row_bytes > max_row_bytes) {
        goto cleanup;
    }
    row = calloc(1, row_bytes);
    if (row == NULL) {
        goto cleanup;
    }
    for (int pass = 0; pass < passes; ++pass) {
        uint32_t x_start = passes == 1 ? 0 : PNG_PASS_START_COL(pass);
        uint32_t x_step = passes == 1 ? 1 : PNG_PASS_COL_OFFSET(pass);
        for (png_uint_32 y = 0; y < height; ++y) {
            png_read_row(png, row, NULL);
            /* libpng expands this pass into full-width coordinates. Only its
             * actual samples are valid: the other bytes may belong to another
             * row, not this row's previous pass. Consume each source pixel once
             * instead of retaining a full source image for libpng to combine.
             * Empty passes and synthetic rows contribute nothing. */
            if (x_start < width &&
                (passes == 1 || PNG_ROW_IN_INTERLACE_PASS(y, pass)) &&
                callback(context, width, height, y, x_start, x_step, row) != 0) {
                goto cleanup;
            }
        }
    }
    png_read_end(png, NULL);
    result = 1;

cleanup:
    free((void *)row);
    png_destroy_read_struct(&png, &info, NULL);
    return result;
}
