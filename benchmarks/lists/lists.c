#include <stdio.h>
#include <stdlib.h>

static int descending(const void *a, const void *b) {
    long long x = *(const long long *)a, y = *(const long long *)b;
    return (x < y) - (x > y);
}

int main(void) {
    size_t len = 1, cap = 1 << 22;
    long long *numbers = malloc(cap * sizeof *numbers);
    numbers[0] = 1;
    for (int t = 0; t < 22; t++) {
        long long shift = (long long)len;
        size_t n = len;
        for (size_t i = 0; i < n; i++) numbers[len++] = numbers[i] + shift;
    }
    size_t count = 0;
    for (size_t i = 0; i < len; i++)
        if (numbers[i] > 1000) numbers[count++] = numbers[i];
    qsort(numbers, count, sizeof *numbers, descending);
    if (count > 100000) count = 100000;
    long long total = 0;
    for (size_t i = 0; i < count; i++) { numbers[i] *= 3; total += numbers[i]; }
    printf("%zu\n%lld\n", count, total);
    free(numbers);
    return 0;
}
