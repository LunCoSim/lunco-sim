/* A C library of "another computer", for scripts/check_same_bits.sh: every
 * elementary function answers one unit in the last place above the installed
 * one. Preload it; a program whose result changes depends on the C library. */
#define _GNU_SOURCE
#include <dlfcn.h>
#include <math.h>

#define SHIFTED(value, next) \
    (((value) == 0 || (value) == 1 || (value) == -1 || !isfinite(value)) ? (value) : next(value, INFINITY))

#define UNARY(name) \
    double name(double x) { \
        static double (*real)(double); \
        if (!real) real = dlsym(RTLD_NEXT, #name); \
        double value = real(x); \
        return SHIFTED(value, nextafter); \
    } \
    float name##f(float x) { \
        static float (*real)(float); \
        if (!real) real = dlsym(RTLD_NEXT, #name "f"); \
        float value = real(x); \
        return SHIFTED(value, nextafterf); \
    }

#define BINARY(name) \
    double name(double x, double y) { \
        static double (*real)(double, double); \
        if (!real) real = dlsym(RTLD_NEXT, #name); \
        double value = real(x, y); \
        return SHIFTED(value, nextafter); \
    } \
    float name##f(float x, float y) { \
        static float (*real)(float, float); \
        if (!real) real = dlsym(RTLD_NEXT, #name "f"); \
        float value = real(x, y); \
        return SHIFTED(value, nextafterf); \
    }

UNARY(sin) UNARY(cos) UNARY(tan) UNARY(asin) UNARY(acos) UNARY(atan)
UNARY(sinh) UNARY(cosh) UNARY(tanh) UNARY(asinh) UNARY(acosh) UNARY(atanh)
UNARY(exp) UNARY(exp2) UNARY(expm1) UNARY(cbrt)
UNARY(log) UNARY(log2) UNARY(log10) UNARY(log1p)
BINARY(atan2) BINARY(pow) BINARY(hypot)

void sincos(double x, double *s, double *c) { *s = sin(x); *c = cos(x); }
void sincosf(float x, float *s, float *c) { *s = sinf(x); *c = cosf(x); }
