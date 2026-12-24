#import <AppKit/AppKit.h>
#import <QuartzCore/QuartzCore.h>
#include <stdbool.h>

bool companion_confetti_burst(bool sound) {
    @autoreleasepool {
        if (![NSThread isMainThread]) return false;
        [NSApplication sharedApplication];
        [NSApp setActivationPolicy:NSApplicationActivationPolicyAccessory];

        NSScreen *screen = NSScreen.mainScreen;
        NSPoint cursor = NSEvent.mouseLocation;
        for (NSScreen *candidate in NSScreen.screens) {
            if (NSPointInRect(cursor, candidate.frame)) {
                screen = candidate;
                break;
            }
        }
        if (!screen) return false;

        NSPanel *panel = [[NSPanel alloc]
            initWithContentRect:screen.frame
                      styleMask:NSWindowStyleMaskBorderless | NSWindowStyleMaskNonactivatingPanel
                        backing:NSBackingStoreBuffered
                          defer:NO
                         screen:nil];
        panel.opaque = NO;
        panel.releasedWhenClosed = NO;
        panel.backgroundColor = NSColor.clearColor;
        panel.hasShadow = NO;
        panel.ignoresMouseEvents = YES;
        panel.level = NSStatusWindowLevel;
        panel.collectionBehavior = NSWindowCollectionBehaviorMoveToActiveSpace |
                                   NSWindowCollectionBehaviorFullScreenAuxiliary |
                                   NSWindowCollectionBehaviorIgnoresCycle;
        NSView *view = panel.contentView;
        view.wantsLayer = YES;
        CALayer *canvas = view.layer;
        CGFloat width = NSWidth(view.bounds);
        CGFloat height = NSHeight(view.bounds);
        const NSTimeInterval duration = 1.35;
        NSArray<NSColor *> *palette = @[
            NSColor.systemPinkColor, NSColor.systemOrangeColor, NSColor.systemYellowColor,
            NSColor.systemBlueColor, NSColor.systemGreenColor, NSColor.systemPurpleColor
        ];
        for (NSUInteger i = 0; i < 110; ++i) {
            CALayer *piece = [CALayer layer];
            piece.backgroundColor = palette[i % palette.count].CGColor;
            piece.bounds = CGRectMake(0, 0, 5 + arc4random_uniform(9), 5 + arc4random_uniform(9));
            piece.opacity = 0;
            [canvas addSublayer:piece];

            double side = i % 2 == 0 ? 1 : -1;
            CGFloat x = width * (side > 0 ? 0.17 : 0.83);
            CGFloat drift = width * (0.03 + arc4random_uniform(44) * 0.01) * side;
            CGFloat y = height * (0.35 + arc4random_uniform(58) * 0.01);
            CGMutablePathRef path = CGPathCreateMutable();
            CGPathMoveToPoint(path, NULL, x, height * 0.17);
            CGPathAddQuadCurveToPoint(path, NULL, x + drift * 0.65, y, x + drift, height * 0.04);
            CAKeyframeAnimation *flight = [CAKeyframeAnimation animationWithKeyPath:@"position"];
            flight.path = path;
            flight.duration = duration;
            CGPathRelease(path);

            CABasicAnimation *spin = [CABasicAnimation animationWithKeyPath:@"transform.rotation"];
            spin.fromValue = @0;
            spin.toValue = @(side * (3 + arc4random_uniform(12)));
            spin.duration = duration;

            CAKeyframeAnimation *fade = [CAKeyframeAnimation animationWithKeyPath:@"opacity"];
            fade.values = @[@1, @1, @0];
            fade.keyTimes = @[@0, @0.6, @1];
            fade.duration = duration;

            CAAnimationGroup *burst = [CAAnimationGroup animation];
            burst.animations = @[flight, spin, fade];
            burst.duration = duration;
            [piece addAnimation:burst forKey:@"burst"];
        }

        [panel orderFrontRegardless];
        NSSound *chime = sound ? [NSSound soundNamed:@"Glass"] : nil;
        [chime play];
        NSDate *end = [NSDate dateWithTimeIntervalSinceNow:duration];
        while (end.timeIntervalSinceNow > 0) {
            [[NSRunLoop currentRunLoop] runUntilDate:end];
        }
        [panel orderOut:nil];
        [panel close];
        return true;
    }
}
