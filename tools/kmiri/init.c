/* Native counterpart of the system call script of dk-user.toml: the same
   system calls in the same order, then the results on the console, then
   power off as `poweroff -f` does. Under KMiri the script replaces it. */
static long sc(long n, long a, long b, long c, long d, long e, long f) {
    long r;
    register long r10 __asm__("r10") = d, r8 __asm__("r8") = e, r9 __asm__("r9") = f;
    __asm__ volatile("syscall" : "=a"(r) : "a"(n), "D"(a), "S"(b), "d"(c), "r"(r10), "r"(r8), "r"(r9)
                     : "rcx", "r11", "memory");
    return r;
}
static void put(const char *s, long n) { sc(1, 1, (long)s, n, 0, 0, 0); }
static void putnum(const char *what, long v) {
    char b[24]; int i = 23; int neg = v < 0; unsigned long u = neg ? -v : v;
    b[i--] = '\n'; do { b[i--] = '0' + u % 10; u /= 10; } while (u);
    if (neg) b[i--] = '-';
    int n = 0; while (what[n]) n++;
    put(what, n); put(b + i + 1, 23 - i);
}
static void copy(char *d, const char *s, int n) { for (int i = 0; i < n; i++) d[i] = s[i]; }
void _start(void) {
    long r[8];
    char *buf = (char *)sc(9, 0, 0x1000, 3, 0x22, -1, 0);          /* step 0: mmap */
    r[0] = (long)buf;
    copy(buf, "/hello.txt", 11);                                    /* step 1 */
    copy(buf + 64, "hello\n", 6);                                   /* step 2 */
    long fd = sc(2, (long)buf, 0x42, 0644, 0, 0, 0);                /* step 3: open */
    r[3] = fd;
    r[4] = sc(1, fd, (long)buf + 64, 6, 0, 0, 0);                   /* step 4: write */
    r[5] = sc(1, fd + 1, (long)buf + 64, 6, 0, 0, 0);               /* step 5: write */
    r[6] = sc(8, fd, 0, 0, 0, 0, 0);                                /* step 6: lseek */
    r[7] = sc(0, fd, (long)buf + 128, 6, 0, 0, 0);                  /* step 7: read */
    int ok = 1;                                                     /* step 8: check */
    for (int i = 0; i < 6; i++) ok &= buf[128 + i] == "hello\n"[i];
    putnum("step 0 mmap: ", r[0]);
    putnum("step 3 open: ", r[3]);
    putnum("step 4 write: ", r[4]);
    putnum("step 5 write: ", r[5]);
    putnum("step 6 lseek: ", r[6]);
    putnum("step 7 read: ", r[7]);
    put(ok ? "step 8 check: OK\n" : "step 8 check: MISMATCH\n", ok ? 17 : 23);
    sc(169, 0xfee1dead, 672274793, 0x4321fedc, 0, 0, 0);           /* step 9: reboot(POWER_OFF) */
    for (;;) {}
}
