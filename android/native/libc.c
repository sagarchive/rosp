/* Link-time stand-in for Android's libc.so. It only tells the linker that these
   functions exist there; the real ones are used on the phone. */
void memcpy(void) {}
void memmove(void) {}
void memset(void) {}
void memcmp(void) {}
void bcmp(void) {}
void strlen(void) {}
