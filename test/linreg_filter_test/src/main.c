#include "../../support/check.h"
#include "util.h"

static void check_window_and_reset(void) {
    tLinregFilter filter;
    linreg_filter_init(&filter, 1);
    for (size_t i = 0; i < 3; ++i) {
        double slope = 0.0;
        double offset = 0.0;
        CHECK(!linreg_filter_calc(&filter, (double)i, 2.0, &slope, &offset), "one sample cannot be fitted");
        CHECK(linreg_filter_count(&filter) == 1 && slope == 1.0 && offset == 2.0, "unexpected warm-up state");
    }

    linreg_filter_init(&filter, LINREG_FILTER_MAX_SIZE + 1);
    CHECK(linreg_filter_size(&filter) == LINREG_FILTER_MAX_SIZE, "window size was not clamped");
    CHECK(linreg_filter_count(&filter) == 0, "initialization did not reset the sample count");
    CHECK(!linreg_filter_calc(&filter, 0x1p60, 0x1p59, NULL, NULL), "first sample cannot be fitted");

    for (size_t i = 1; i <= 2 * LINREG_FILTER_MAX_SIZE; ++i) {
        const double step = (double)i * 512.0;
        double slope = 0.0;
        double offset = 1.0;
        CHECK(linreg_filter_calc(&filter, 0x1p60 + step, 0x1p59 - 2.0 * step, &slope, &offset), "linear fit failed at sample %zu", i);
        CHECK(slope == -2.0 && offset == 0.0, "unexpected fit at sample %zu", i);
    }

    CHECK(linreg_filter_count(&filter) == LINREG_FILTER_MAX_SIZE && filter.ai == 1, "unexpected state after buffer wraparound");
}

static void check_variance_guards(void) {
    tLinregFilter filter;
    double slope = 17.0;
    double offset = 23.0;

    linreg_filter_init(&filter, 2);
    CHECK(!linreg_filter_calc(&filter, 0.0, 0.0, NULL, NULL), "first sample cannot be fitted");
    CHECK(linreg_filter_calc(&filter, 1.0, 2.0, NULL, NULL), "nondegenerate fit failed");
    CHECK(!linreg_filter_calc(&filter, 1.0, 3.0, &slope, &offset), "constant x must be rejected");
    CHECK(!linreg_filter_calc(&filter, 2.0, 3.0, &slope, &offset), "constant y must be rejected");
    CHECK(slope == 17.0 && offset == 23.0, "a failed fit wrote to the output pointers");
    CHECK(filter.slope == 2.0 && filter.y_out == 0.0, "a failed fit overwrote the cached fit");

    // Each variance is nonzero, but their product rounds to zero in double precision.
    linreg_filter_init(&filter, 2);
    CHECK(!linreg_filter_calc(&filter, 0.0, 0.0, NULL, NULL), "first sample cannot be fitted");
    CHECK(!linreg_filter_calc(&filter, 0x1p-300, 0x1p-300, &slope, &offset), "a zero variance product must be rejected");
    CHECK(slope == 17.0 && offset == 23.0, "a failed fit wrote to the output pointers");

    linreg_filter_init(&filter, 2);
    CHECK(!linreg_filter_calc(&filter, 0.0, 0.0, NULL, NULL), "first sample cannot be fitted");
    CHECK(linreg_filter_calc(&filter, 0x1p-260, 0x1p-260, &slope, &offset), "a nonzero subnormal variance product must be accepted");
    CHECK(slope == 1.0 && offset == 0.0, "unexpected tiny-sample fit");
}

int main(void) {
    check_window_and_reset();
    check_variance_guards();
    return 0;
}
