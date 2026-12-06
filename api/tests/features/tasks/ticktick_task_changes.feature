Feature: Changing TickTick tasks
  TickTick owns the tasks it hosts: a change made here reaches TickTick first, and a task
  that leaves the Inbox loses its notification. A task can also be created from a
  notification, with or without a time of the day, or linked to one.

  Background:
    Given I am signed in
    And I am connected to TickTick, syncing its tasks
    And my TickTick inbox is mirrored as a context

  Rule: A change to a task reaches TickTick

    Background:
      Given I have a TickTick task in my Inbox
      And the notification of that TickTick task is unread

    Scenario: Deleting a task deletes it in TickTick and deletes its notification
      Given TickTick deletes that task, once
      When I mark that TickTick task as deleted
      Then the patched TickTick task is deleted
      And the notification of that TickTick task is deleted

    Scenario: Completing a task completes it in TickTick and deletes its notification
      Given TickTick completes that task, once
      When I mark that TickTick task as done
      Then the patched TickTick task is done
      And the patched TickTick task has a completion date
      And the notification of that TickTick task is deleted

    Scenario: A rename alone reaches TickTick, with the real project id
      Given TickTick renames that task to "Reply to Marc about the billing thread", once, with its real project id
      When I rename that TickTick task to "Reply to Marc about the billing thread"
      Then the patched TickTick task is titled "Reply to Marc about the billing thread", and so is that task when I read it again
      And the notification of that TickTick task is still unread

  Rule: A task is created from a notification

    Background:
      Given I am connected to GitHub
      And the TickTick list "Project2" of the id "tt_proj_2222" is mirrored as a context
      And I have a GitHub notification
      And GitHub accepts to mark that notification as done

    Scenario: A task created from a notification is added to TickTick and takes the place of the notification
      Given TickTick creates the item in the project Project2, as the Universal Inbox item, and then serves it
      When I create a TickTick task from that notification, in the project Project2
      Then the task that I created is the TickTick item in the project Project2, and its notification is deleted and was read just now
      And the notification stays linked to the TickTick task that I created
      And the TickTick create request of that creation carried a due date only: no start date and no time zone

    Scenario: A task created with a time of the day reaches TickTick with its schedule
      Given TickTick creates the item in the project Project2, from 12:00 to 12:30 UTC on 2026-06-29, in the time zone Europe/Paris, and then serves it
      When I create a TickTick task from that notification, in the project Project2, due at 12:00 UTC on 2026-06-29, at 14:00 for 30 minutes in Europe/Paris
      Then the task that I created is the TickTick item in the project Project2, and its notification is deleted and was read just now
      And the notification stays linked to the TickTick task that I created

  Rule: A notification is linked to an existing task

    Scenario: Linking a notification adds its title to the body of the task, sent with the real project id
      Given I am connected to GitHub
      And I have a GitHub notification
      And GitHub accepts to mark that notification as done
      And I have a TickTick task in the project Project2, with the body "existing body"
      And TickTick adds the notification title to the body of that task, once, with its real project id
      When I link that notification to that TickTick task, deleting it
      Then that TickTick task, read again, has the title of that notification in its body

  Rule: Another user cannot spend my notification

    Background:
      Given I am connected to GitHub
      And I have a GitHub notification
      And GitHub accepts to mark that notification as done
      And another user is signed in

    Scenario: Another user cannot create a TickTick task from my notification
      Given that other user has their own TickTick connection, with an access token of their own, and their own notification of the same GitHub thread
      And TickTick is not asked anything
      When that other user creates a TickTick task from my notification, in the project Project2
      Then the app answers 403
      And my GitHub notification, read again, is exactly as it was, with no task
      And the notification of that other user, read by that other user, is exactly as it was

    Scenario: Another user cannot link my notification to their TickTick task
      Given that other user has their own TickTick connection, with an access token of their own, and their own notification of the same GitHub thread
      And that other user has their own TickTick task
      And TickTick is not asked anything
      When that other user links my notification to their TickTick task, deleting it
      Then the app answers 403
      And my GitHub notification, read again, is exactly as it was, with no task
      And the notification of that other user, read by that other user, is exactly as it was

  Rule: A task moves between TickTick projects that are told by their id

    Scenario: A move between two projects that share a name reaches TickTick
      Given TickTick lists two projects named "Errands", "tt_proj_from" and "tt_proj_to"
      And the TickTick list "Errands" of the id "tt_proj_from" is mirrored as a context
      And the TickTick list "Errands" of the id "tt_proj_to" is mirrored as a context
      And I have a TickTick task in the project "tt_proj_from"
      And TickTick moves that task to the project "tt_proj_to", once
      When I move that TickTick task to the project "tt_proj_to"
      Then the patched TickTick task is still in the project named "Errands"

  Rule: A task is not moved to a TickTick list that is not mirrored yet

    Scenario: The move is refused before anything is sent to TickTick
      Given TickTick lists two projects named "Errands", "tt_proj_from" and "tt_proj_to"
      And the TickTick list "Errands" of the id "tt_proj_from" is mirrored as a context
      And I have a TickTick task in the project "tt_proj_from"
      When I try to move that TickTick task to the project "tt_proj_to"
      Then the app answers 400

  Rule: A task whose list is not mirrored yet starts in the inbox

    Scenario: A task created in a list that is not mirrored yet is bound to the inbox
      Given I am connected to GitHub
      And I have a GitHub notification
      And GitHub accepts to mark that notification as done
      And TickTick creates the item in the project Project2, as the Universal Inbox item, and then serves it
      When I create a TickTick task from that notification, in the project Project2
      Then the task that I created is in my context "Inbox"
