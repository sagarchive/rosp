/* The only program on the Linux that checks the virtual Moto G3: it prints
 * what the touch screen and the buttons report. */
#include <fcntl.h>
#include <linux/input.h>
#include <poll.h>
#include <stdio.h>
#include <sys/ioctl.h>
#include <sys/mount.h>
#include <unistd.h>

int main(void)
{
    struct pollfd files[16];
    char path[64], name[80] = "";
    int count = 0;

    mount("dev", "/dev", "devtmpfs", 0, 0);
    dup2(open("/dev/kmsg", O_WRONLY), 1);
    setvbuf(stdout, 0, _IOLBF, 0);
    sleep(12); /* until the drivers settled */
    for (int i = 0; i < 16; i++) {
        snprintf(path, sizeof path, "/dev/input/event%d", i);
        int file = open(path, O_RDONLY);
        if (file < 0)
            continue;
        ioctl(file, EVIOCGNAME(sizeof name), name);
        printf("INPUT %d %s\n", i, name);
        files[count].fd = file;
        files[count++].events = POLLIN;
    }
    printf("READY\n");
    for (;;) {
        poll(files, count, -1);
        for (int i = 0; i < count; i++) {
            struct input_event e;
            if (files[i].revents && read(files[i].fd, &e, sizeof e) == sizeof e && e.type)
                printf("EVENT %d %d %d\n", e.type, e.code, e.value);
        }
    }
}
