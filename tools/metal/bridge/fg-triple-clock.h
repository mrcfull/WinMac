// When each picture of an interval is due with WINMAC_METALFX_FG_FACTOR=3 (fg-triple.h). Plain C, so that
// tools/macos/tests/fg-triple.sh can try it without a display. All times are seconds on one clock.
#pragma once
#include <math.h>

typedef struct {
    double next; // when the next interval's first picture is due if it comes in time; 0: start afresh
    double step; // from the last picture of the interval before to `next`
} FG3Clock;

// From now to the first picture. Its copy waits on the GPU behind the title's next frame: with 2 ms one first picture in ten
// came a step of the display late (M5 Pro, 30 rendered frames a second at 22 ms of GPU each).
#define FG3_LEAD 0.006
#define FG3_SLACK 0.003 // what a picture may come early by and be left alone, against uneven frame times

// Fills due[0..count) for a picture whose `count` presents (made ones, then the real one) are ready at `ready`, spread
// evenly over `dt`. A late picture moves the clock back at once. One that comes early keeps the cadence, and the wait
// for it shrinks by a thirtieth each time. A longer wait, such as a hitch leaves behind, shrinks by a third of a step each
// time: gone within a second, and no picture is ever due before the one shown last (the display would drop one of the two).
static void fg3_plan(FG3Clock *c, double ready, double dt, int count, double *due)
{
    if (!(dt > 0.004)) dt = 0.004;
    if (dt > 0.125) dt = 0.125;
    if (count < 1) count = 1;
    double soonest = ready + FG3_LEAD, start = c->next, step = dt / count;
    if (!(start > soonest)) start = soonest;
    else if (start > soonest + 0.5) start = soonest; // no wait of ours: the clock itself jumped
    else if (start > soonest + FG3_SLACK) {
        double more = start - soonest - FG3_SLACK;
        // (of the shorter step: one picture after three would otherwise be due with the last of them)
        start -= more > step ? (c->step > 0 && c->step < step ? c->step : step) / 3 : more / 30;
    }
    for (int i = 0; i < count; i++) due[i] = start + i * step;
    c->next = start + count * step;
    c->step = step;
}

// A made picture whose time has gone by a whole step only delays those after it.
static int fg3_stale(double now, double due, double dt, int count) { return now > due + dt / count; }
