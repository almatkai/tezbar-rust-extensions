#import <Foundation/Foundation.h>
#import <CoreLocation/CoreLocation.h>
#import <EventKit/EventKit.h>
#include <stdlib.h>
#include <string.h>

static char *encode(id value) {
    NSData *data = [NSJSONSerialization dataWithJSONObject:value options:0 error:NULL];
    NSString *json = [[NSString alloc] initWithData:data encoding:NSUTF8StringEncoding];
    return strdup(json.UTF8String ?: "{}");
}

static BOOL full_access(EKEntityType type) {
    EKAuthorizationStatus status = [EKEventStore authorizationStatusForEntityType:type];
    if (@available(macOS 14.0, *)) {
        return status == EKAuthorizationStatusFullAccess;
    }
    return status == EKAuthorizationStatusAuthorized;
}

static NSString *authorization(EKEntityType type) {
    if (full_access(type)) return @"granted";
    return [EKEventStore authorizationStatusForEntityType:type] == EKAuthorizationStatusNotDetermined
        ? @"available" : @"denied";
}

static BOOL wait_for(dispatch_semaphore_t semaphore, int seconds) {
    return dispatch_semaphore_wait(semaphore, dispatch_time(DISPATCH_TIME_NOW, seconds * NSEC_PER_SEC)) == 0;
}

static BOOL request_access(EKEventStore *store, EKEntityType type) {
    if (![authorization(type) isEqualToString:@"available"]) return YES;
    dispatch_semaphore_t completion = dispatch_semaphore_create(0);
    void (^reply)(BOOL, NSError *) = ^(BOOL granted, NSError *error) {
        dispatch_semaphore_signal(completion);
    };
    if (@available(macOS 14.0, *)) {
        if (type == EKEntityTypeEvent) [store requestFullAccessToEventsWithCompletion:reply];
        else [store requestFullAccessToRemindersWithCompletion:reply];
    } else {
        [store requestAccessToEntityType:type completion:reply];
    }
    return wait_for(completion, 25);
}

static id epoch(NSDate *date) {
    return date ? @((long long)date.timeIntervalSince1970) : NSNull.null;
}

static void sources(NSMutableArray *result, NSArray<EKCalendar *> *calendars, NSString *kind) {
    for (EKCalendar *calendar in calendars) {
        [result addObject:@{@"id": calendar.calendarIdentifier, @"title": calendar.title ?: @"",
            @"source": calendar.source.title ?: @"", @"kind": kind}];
    }
}

static NSString *first_web_link(NSURL *url, NSString *notes, NSDataDetector *detector) {
    NSString *scheme = url.scheme.lowercaseString;
    if (url.host.length && ([scheme isEqualToString:@"http"] || [scheme isEqualToString:@"https"])) {
        return url.absoluteString;
    }
    if (notes.length) {
        NSURL *link = [detector firstMatchInString:notes options:0 range:NSMakeRange(0, notes.length)].URL;
        NSString *scheme = link.scheme.lowercaseString;
        if (link.host.length && ([scheme isEqualToString:@"http"] || [scheme isEqualToString:@"https"])) {
            return link.absoluteString;
        }
    }
    return @"";
}

static NSString *reminder_revision(EKReminder *reminder) {
    NSDate *modified = reminder.lastModifiedDate;
    return modified ? [NSString stringWithFormat:@"%.17g", modified.timeIntervalSinceReferenceDate] : @"";
}

static NSDictionary *snapshot(EKEventStore *store, NSString *action, BOOL events, BOOL reminders) {
    BOOL agenda = [action isEqualToString:@"agenda"];
    BOOL readAll = [action isEqualToString:@"sources"];
    NSMutableArray *sourceList = [NSMutableArray new];
    NSMutableArray *eventList = [NSMutableArray new];
    NSMutableArray *reminderList = [NSMutableArray new];
    NSString *localDate = [NSDateFormatter localizedStringFromDate:NSDate.date
        dateStyle:NSDateFormatterShortStyle timeStyle:NSDateFormatterNoStyle];
    NSMutableDictionary *result = [@{@"sources": sourceList, @"events": eventList, @"reminders": reminderList,
        @"localDate": localDate,
        @"eventAccess": authorization(EKEntityTypeEvent), @"reminderAccess": authorization(EKEntityTypeReminder)} mutableCopy];
    if ((events || readAll) && full_access(EKEntityTypeEvent)) {
        NSArray<EKCalendar *> *calendars = [store calendarsForEntityType:EKEntityTypeEvent];
        sources(sourceList, calendars, @"calendar");
        if (agenda && calendars.count > 0) {
            NSCalendar *local = NSCalendar.currentCalendar;
            NSDate *start = [local startOfDayForDate:NSDate.date];
            NSDate *end = [local dateByAddingUnit:NSCalendarUnitDay value:7 toDate:start options:0];
            NSPredicate *predicate = [store predicateForEventsWithStartDate:start endDate:end calendars:calendars];
            // Keep the earliest instances for the upcoming-event indicator.
            NSArray<EKEvent *> *matches = [[store eventsMatchingPredicate:predicate]
                sortedArrayUsingSelector:@selector(compareStartDateWithEvent:)];
            NSDataDetector *detector = [NSDataDetector dataDetectorWithTypes:NSTextCheckingTypeLink error:NULL];
            for (EKEvent *event in matches) {
                if (eventList.count == 1024) break;
                [eventList addObject:@{@"id": event.calendarItemIdentifier ?: @"", @"sourceId": event.calendar.calendarIdentifier,
                    @"title": event.title ?: @"Untitled event", @"start": epoch(event.startDate),
                    @"end": epoch(event.endDate), @"allDay": @(event.allDay),
                    @"recurring": @(event.hasRecurrenceRules), @"url": first_web_link(event.URL, event.notes, detector)}];
            }
        }
    }
    if ((reminders || readAll) && full_access(EKEntityTypeReminder)) {
        NSArray<EKCalendar *> *calendars = [store calendarsForEntityType:EKEntityTypeReminder];
        sources(sourceList, calendars, @"reminders");
        if (agenda && calendars.count > 0) {
            dispatch_semaphore_t complete = dispatch_semaphore_create(0);
            __block NSArray<EKReminder *> *matches;
            NSPredicate *query = [store predicateForIncompleteRemindersWithDueDateStarting:nil ending:nil calendars:calendars];
            id pending = [store fetchRemindersMatchingPredicate:query completion:^(NSArray<EKReminder *> *items) {
                matches = items;
                dispatch_semaphore_signal(complete);
            }];
            if (wait_for(complete, 8)) {
                // Nil indicates EventKit could not return reminders.
                if (!matches) result[@"reminderError"] = @"Reminders are unavailable";
                for (EKReminder *reminder in matches) {
                    if (reminderList.count == 1024) break;
                    NSDateComponents *due = reminder.dueDateComponents;
                    NSDate *date = due ? [(due.calendar ?: NSCalendar.currentCalendar) dateFromComponents:due] : nil;
                    [reminderList addObject:@{@"id": reminder.calendarItemIdentifier, @"sourceId": reminder.calendar.calendarIdentifier,
                        @"title": reminder.title ?: @"Untitled reminder", @"due": epoch(date),
                        @"modifiedAt": reminder_revision(reminder),
                        @"priority": @(reminder.priority), @"writable": @(reminder.calendar.allowsContentModifications)}];
                }
            } else {
                if (pending) [store cancelFetchRequest:pending];
                result[@"reminderError"] = @"Reading reminders timed out";
            }
        }
    }
    return result;
}

char *daily_calendar(const char *operation, const char *identifier, const char *source,
                     const char *title, const char *modified_at, BOOL events, BOOL reminders) {
    @autoreleasepool {
        NSString *action = [NSString stringWithUTF8String:operation];
        EKEventStore *store = [EKEventStore new];
        if ([action isEqualToString:@"allow-events"] || [action isEqualToString:@"allow-reminders"]) {
            EKEntityType type = [action isEqualToString:@"allow-events"] ? EKEntityTypeEvent : EKEntityTypeReminder;
            if (!request_access(store, type)) return encode(@{@"error": @"Calendar permission request timed out"});
            return encode(@{@"access": authorization(type)});
        }
        if ([action isEqualToString:@"complete"] || [action isEqualToString:@"delete"]) {
            if (!full_access(EKEntityTypeReminder)) return encode(@{@"error": @"Reminders access is unavailable"});
            NSString *itemID = [NSString stringWithUTF8String:identifier];
            NSString *sourceID = [NSString stringWithUTF8String:source];
            EKCalendarItem *item = [store calendarItemWithIdentifier:itemID];
            if (![item isKindOfClass:EKReminder.class]
                || !item.calendar.allowsContentModifications
                || ![item.calendar.calendarIdentifier isEqualToString:sourceID]) {
                return encode(@{@"error": @"Reminder is no longer writable in the original list"});
            }
            EKReminder *reminder = (EKReminder *)item;
            if (reminder.isCompleted) return encode(@{@"error": @"Reminder is already complete"});
            if (![(reminder.title ?: @"Untitled reminder") isEqualToString:[NSString stringWithUTF8String:title]]
                || ![reminder_revision(reminder) isEqualToString:[NSString stringWithUTF8String:modified_at]]) {
                return encode(@{@"error": @"Reminder changed. Use the current menu."});
            }
            NSError *error = nil;
            BOOL ok;
            if ([action isEqualToString:@"complete"]) {
                reminder.completed = YES;
                ok = [store saveReminder:reminder commit:YES error:&error];
            } else {
                ok = [store removeReminder:reminder commit:YES error:&error];
            }
            return ok ? encode(@{@"ok": @YES}) : encode(@{@"error": error.localizedDescription ?: @"Could not update reminder"});
        }
        return encode(snapshot(store, action, events, reminders));
    }
}

char *daily_geocode(const char *input) {
    @autoreleasepool {
        NSString *address = [NSString stringWithUTF8String:input];
        dispatch_semaphore_t completion = dispatch_semaphore_create(0);
        __block NSArray<CLPlacemark *> *matches;
        // CLGeocoder callbacks run on the main queue, serviced by the Rust entry point.
        CLGeocoder *geocoder = [CLGeocoder new];
        [geocoder geocodeAddressString:address completionHandler:^(NSArray<CLPlacemark *> *marks, NSError *error) {
            matches = marks;
            dispatch_semaphore_signal(completion);
        }];
        if (!wait_for(completion, 10)) {
            [geocoder cancelGeocode];
            return encode(@{@"error": @"Address lookup timed out"});
        }
        CLPlacemark *mark = matches.firstObject;
        if (!mark.location) return encode(@{@"error": @"Address could not be resolved. Check the address or enter coordinates."});
        CLLocationCoordinate2D coords = mark.location.coordinate;
        return encode(@{@"latitude": @(coords.latitude), @"longitude": @(coords.longitude),
            @"street": mark.thoroughfare ?: @"", @"city": mark.locality ?: @"", @"country": mark.country ?: @""});
    }
}

void daily_pump_main_queue(void) {
    @autoreleasepool {
        CFRunLoopRunInMode(kCFRunLoopDefaultMode, 0.02, false);
    }
}
