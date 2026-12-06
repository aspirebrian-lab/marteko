#include <math.h>
#include <stdio.h>

int main(void) {
    double total = 0.0, sign = 1.0;
    for (long long k = 1; k <= 200000000LL; k++) {
        total += sign / (double)(2 * k - 1);
        sign = -sign;
    }
    double pi = total * 4.0;
    printf("%lld\n", (long long)llround(pi * 1e9));
    return 0;
}
