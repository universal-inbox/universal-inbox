Feature: Contexts survive the upstream deletion and archival of their project
  A context is never removed in response to an upstream event. A project deleted in Todoist
  leaves a tombstone that keeps its binding, and a project archived there leaves an archived
  context. What Universal Inbox owns under them stays where it is, and the same project coming
  back is reconnected.

  Background:
    Given I am signed in
    And I am connected to Todoist

  Rule: A project deleted upstream leaves a tombstone

    Scenario: The tombstone keeps its binding, and what I own under it is untouched
      Given Todoist lists these projects:
        | id   | name  | state  | parent | inbox |
        | 1111 | Inbox | active |        | yes   |
        | 3333 | Gone  | active |        |       |
        | 4444 | Kept  | active | 3333   |       |
      When I sync the tasks of my Todoist connection, which reports no item
      And I own the context "Mine", under the context "Gone"
      And I attach the link "https://example.com/doc" to the context "Gone"
      And I remember my contexts
      And Todoist now lists these projects:
        | id   | name  | state  | parent | inbox |
        | 1111 | Inbox | active |        | yes   |
        | 4444 | Kept  | active |        |       |
      And the cached list of Todoist projects expires
      And I sync the tasks of my Todoist connection again, which reports no item
      Then my contexts are, each with an empty note:
        | name  | project | mirrored | parent | status     |
        | Inbox | 1111    | yes      |        | Active     |
        | Gone  | 3333    | yes      |        | Tombstoned |
        | Kept  | 4444    | yes      |        | Active     |
        | Mine  |         | no       | Gone   | Active     |
      And the context "Mine" is exactly as I remembered it
      And the context "Gone" still lists the link "https://example.com/doc"

  Rule: A project archived upstream is archived, not tombstoned

    Scenario: The archived context keeps its binding and its attachments
      Given Todoist lists these projects:
        | id   | name  | state  | parent | inbox |
        | 1111 | Inbox | active |        | yes   |
        | 3333 | Old   | active |        |       |
      When I sync the tasks of my Todoist connection, which reports no item
      And I attach the link "https://example.com/doc" to the context "Old"
      And Todoist now lists these projects:
        | id   | name  | state    | parent | inbox |
        | 1111 | Inbox | active   |        | yes   |
        | 3333 | Old   | archived |        |       |
      And the cached list of Todoist projects expires
      And I sync the tasks of my Todoist connection again, which reports no item
      Then the context "Old" is Archived, and still bound to the Todoist project "3333"
      And the context "Old" still lists the link "https://example.com/doc"

  Rule: A tombstone is reconnected by the same project, never by the same name

    Scenario: The project coming back reconnects its tombstone, under its new name
      Given Todoist lists these projects:
        | id   | name  | state  | parent | inbox |
        | 1111 | Inbox | active |        | yes   |
        | 3333 | Gone  | active |        |       |
      When I sync the tasks of my Todoist connection, which reports no item
      And Todoist now lists these projects:
        | id   | name  | state  | parent | inbox |
        | 1111 | Inbox | active |        | yes   |
      And the cached list of Todoist projects expires
      And I sync the tasks of my Todoist connection again, which reports no item
      Then the context "Gone" is Tombstoned, and still bound to the Todoist project "3333"
      When Todoist now lists these projects:
        | id   | name     | state  | parent | inbox |
        | 1111 | Inbox    | active |        | yes   |
        | 3333 | Returned | active |        |       |
      And the cached list of Todoist projects expires
      And I sync the tasks of my Todoist connection again, which reports no item
      Then my contexts are, each with an empty note:
        | name     | project | mirrored | parent | status |
        | Inbox    | 1111    | yes      |        | Active |
        | Returned | 3333    | yes      |        | Active |

    Scenario: A project recreated with the same name has a new id and does not reconnect the tombstone
      Given Todoist lists these projects:
        | id   | name  | state  | parent | inbox |
        | 1111 | Inbox | active |        | yes   |
        | 3333 | Gone  | active |        |       |
      When I sync the tasks of my Todoist connection, which reports no item
      And Todoist now lists these projects:
        | id   | name  | state  | parent | inbox |
        | 1111 | Inbox | active |        | yes   |
        | 5555 | Gone  | active |        |       |
      And the cached list of Todoist projects expires
      And I sync the tasks of my Todoist connection again, which reports no item
      Then my contexts are, each with an empty note:
        | name  | project | mirrored | parent | status     |
        | Inbox | 1111    | yes      |        | Active     |
        | Gone  | 3333    | yes      |        | Tombstoned |
        | Gone  | 5555    | yes      |        | Active     |

  Rule: Only a full list of projects tombstones

    Scenario: An empty list of projects tombstones nothing
      Given Todoist lists these projects:
        | id   | name  | state  | parent | inbox |
        | 1111 | Inbox | active |        | yes   |
      When I sync the tasks of my Todoist connection, which reports no item
      And Todoist now lists these projects:
        | id | name | state | parent | inbox |
      And the cached list of Todoist projects expires
      And I sync the tasks of my Todoist connection again, which reports no item
      Then the context "Inbox" is Active, and still bound to the Todoist project "1111"

    Scenario: A list of projects that cannot be read tombstones nothing
      Given Todoist lists these projects:
        | id   | name  | state  | parent | inbox |
        | 1111 | Inbox | active |        | yes   |
        | 3333 | Kept  | active |        |       |
      When I sync the tasks of my Todoist connection, which reports no item
      And I sync the tasks of my Todoist connection once more, which reports no item and cannot list the projects
      Then the context "Inbox" is Active, and still bound to the Todoist project "1111"
      And the context "Kept" is Active, and still bound to the Todoist project "3333"

  Rule: Completing a task leaves its attachments

    Scenario: A completed task still lists its attachments
      Given Todoist can list my projects
      And I already have the tasks of every Todoist item, in my Inbox
      And I attach the link "https://example.com/doc" to the task of the Todoist item "1123"
      And Todoist reports its items
      And Todoist reports the item "1123" as completed
      When I sync the tasks of my Todoist connection
      Then the task of the Todoist item "1123" is done, and its notification deleted
      And the task of the Todoist item "1123" still lists the link "https://example.com/doc"
