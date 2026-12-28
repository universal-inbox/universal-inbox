Feature: Mirroring TickTick as contexts
  TickTick is mirrored like Todoist, one level up: its folders and lists are contexts, its tasks
  are bound to their list and nested by their parent, a list is created in a folder, and a folder
  at the root. Every TickTick call is mocked: the folder, list creation and nesting endpoints are
  undocumented upstream.

  Background:
    Given I am signed in
    And I am connected to TickTick, syncing its tasks
    And TickTick has these folders:
      | id | name     |
      | f1 | Personal |
    And TickTick has these lists:
      | id | name           | folder |
      | l1 | Errands        | f1     |
      | l2 | Universal Inbox |        |

  Rule: Folders and lists are mirrored, and tasks are bound and nested

    Scenario: Folders and lists are mirrored, the inbox is the inbox, and every task is bound to its list
      Given TickTick has these tasks:
        | id        | list      | parent |
        | t_inbox   | inbox1111 |        |
        | t_errand  | l1        |        |
      When I sync my TickTick tasks, whatever the time since the last sync
      Then my contexts are, each with an empty note:
        | name            | project  | mirrored | parent   | status |
        | Personal        | group:f1 | yes      |          | Active |
        | Errands         | l1       | yes      | Personal | Active |
        | Universal Inbox | l2       | yes      |          | Active |
        | Inbox           | inbox    | yes      |          | Active |
      And the task of the TickTick item "t_errand" is in the context "Errands"
      And the task of the TickTick item "t_inbox" is in the context "Inbox"

    Scenario: Subtasks nest under their parent whatever the order, and a parent that is not synced leaves the task at the top
      Given TickTick has these tasks:
        | id           | list | parent  |
        | t_grandchild | l1   | t_child |
        | t_child      | l1   | t_parent |
        | t_parent     | l1   |         |
        | t_orphan     | l1   | t_gone  |
      When I sync my TickTick tasks, whatever the time since the last sync
      Then the TickTick tasks are nested as follows, as stored and as the sync returned them:
        | task         | parent   |
        | t_parent     |          |
        | t_child      | t_parent |
        | t_grandchild | t_child  |
        | t_orphan     |          |
      When TickTick now has these tasks:
        | id           | list | parent   |
        | t_grandchild | l1   |          |
        | t_child      | l1   | t_parent |
        | t_parent     | l1   |          |
      And I sync my TickTick tasks, whatever the time since the last sync
      Then the TickTick tasks are nested as follows, as stored and as the sync returned them:
        | task         | parent   |
        | t_grandchild |          |
        | t_child      | t_parent |

    Scenario: A subtask of a Linear task synced to TickTick nests under that Linear task
      Given I am connected to Linear, syncing its tasks into the TickTick list "Errands" of the id "l1"
      And I already have the task of that issue, synced to TickTick as the item "tt_linear_sink" of the list "l1" named "Errands"
      And TickTick has these tasks:
        | id    | list | parent         |
        | t_sub | l1   | tt_linear_sink |
      When I sync my TickTick tasks, whatever the time since the last sync
      Then the task of the TickTick item "t_sub" is nested under the task of that Linear issue

    Scenario: When TickTick fails to list its folders, the lists keep the folder they were mirrored in
      Given TickTick has these tasks:
        | id       | list | parent |
        | t_errand | l1   |        |
      When I sync my TickTick tasks, whatever the time since the last sync
      And I remember my contexts
      And TickTick now fails to list its folders, with the status 404
      And I sync my TickTick tasks, whatever the time since the last sync
      Then the sync brought back 1 task
      And my contexts are exactly as I remembered them

    Scenario: A list that TickTick no longer returns is not tombstoned
      Given TickTick has these tasks:
        | id       | list | parent |
        | t_errand | l1   |        |
      When I sync my TickTick tasks, whatever the time since the last sync
      And I remember my contexts
      And TickTick now has these lists:
        | id | name            | folder |
        | l2 | Universal Inbox |        |
      And I sync my TickTick tasks, whatever the time since the last sync
      Then my contexts are exactly as I remembered them

    Scenario: When TickTick fails to list its folders on the very first sync, the lists are mirrored flat
      Given TickTick fails to list its folders, with the status 500
      When I sync my TickTick tasks, whatever the time since the last sync
      Then the context "Errands" has no parent
      And the context "Universal Inbox" has no parent
      And none of my contexts is a TickTick folder

    Scenario: A task that is gone from the data of its list leaves the active tasks
      Given TickTick has these tasks:
        | id        | list | parent |
        | t_kept    | l1   |        |
        | t_trashed | l1   |        |
      When I sync my TickTick tasks, whatever the time since the last sync
      And TickTick now has these tasks:
        | id     | list | parent |
        | t_kept | l1   |        |
      And I sync my TickTick tasks, whatever the time since the last sync
      Then the task of the TickTick item "t_trashed" is done
      And the task of the TickTick item "t_kept" is active

    Scenario: The context search of TickTick lists the lists a task can go to, never a folder
      When I sync the TickTick folders and lists as contexts
      And I search my TickTick contexts for ""
      Then I find these contexts, in that order:
        | path               |
        | Inbox              |
        | Personal / Errands |
        | Universal Inbox    |
      When I search my Todoist contexts for ""
      Then I find no context

  Rule: TickTick owns the list of a task, once its list is mirrored

    Scenario: A task follows a move to a mirrored list, and keeps its context for a list not mirrored yet
      Given TickTick has these tasks:
        | id       | list | parent |
        | t_errand | l1   |        |
      When I sync my TickTick tasks, whatever the time since the last sync
      Then the task of the TickTick item "t_errand" is in the context "Errands"
      When TickTick now has these tasks:
        | id       | list | parent |
        | t_errand | l2   |        |
      And I sync my TickTick tasks, whatever the time since the last sync
      Then the task of the TickTick item "t_errand" is in the context "Universal Inbox"
      When TickTick creates the list "Trips" as "l9" once its lists are mirrored, with the task "t_errand"
      And I sync my TickTick tasks, whatever the time since the last sync
      Then the sync brought back 1 task
      And the task of the TickTick item "t_errand" is in the context "Universal Inbox"

  Rule: A task is not stored without a context

    Scenario: A creation before the inbox is mirrored is refused
      Given I am connected to GitHub
      And I have a GitHub notification
      And TickTick is never asked to create a task
      When I try to create a TickTick task from that notification, in the project Project2
      Then the app answers 400, with the message "The TickTick inbox is not synchronized yet"
      And my GitHub notification, read again, is exactly as it was, with no task

  Rule: A list is created in a folder

    Background:
      Given I synced the TickTick folders and lists as contexts

    Scenario: A new context under a folder is a list created in that folder, once, then bound to it
      Given TickTick creates the list "Trips" in the folder "f1" as "l9", once
      When I create the context "Trips" under my context "Personal"
      Then the app answers 201
      And the context I created is named "Trips", under "Personal", and bound to the TickTick list "l9"
      When TickTick now has these lists:
        | id | name            | folder |
        | l1 | Errands         | f1     |
        | l2 | Universal Inbox |        |
        | l9 | Trips           | f1     |
      And I sync the TickTick folders and lists as contexts
      Then the context "Trips" is the one I created
      And the context I created is named "Trips", under "Personal", and bound to the TickTick list "l9"

    Scenario: A list just created is found at once, not once the cached projects expire
      Given TickTick lists the list "Trips" as "l9" in the folder "f1" from now on, and creates it when asked
      When I create the context "Trips" under my context "Personal"
      Then the app answers 201
      When I search my TickTick projects for "Trips"
      Then I find only the project "Trips" with the id "l9"

    Scenario: A creation at the list limit of the plan is sent once, says the limit may be reached, and leaves no context
      Given TickTick answers the creation of a list with the status 500, once
      When I remember my contexts
      And I create the context "Trips" under my context "Personal"
      Then the app answers 502, with the message "Couldn’t create ‘Trips’ in TickTick, so nothing was created here. Your TickTick plan may have reached its list limit: if so, remove a list in TickTick first. Otherwise, please try again."
      And my contexts are exactly as I remembered them

    Scenario: Any other failure of the creation keeps the generic message
      Given TickTick answers the creation of a list with the status 400, once
      When I create the context "Trips" under my context "Personal"
      Then the app answers 502, with the message "Couldn’t create ‘Trips’ in TickTick, so nothing was created here. Please try again."

    Scenario Outline: A list takes no child, and the user is pointed to what to do instead
      Given TickTick is never asked to create a list
      When I remember my contexts
      And I create the context "Trips" under my context "<list>"
      Then the app answers 409, with the message "<message>"
      And my contexts are exactly as I remembered them

      Examples:
        | list            | message                                                                                                                                  |
        | Errands         | ‘Errands’ is a TickTick list, and TickTick lists can’t hold other lists. Create the new list under its folder ‘Personal’ instead.         |
        | Universal Inbox | ‘Universal Inbox’ is a TickTick list, and TickTick lists can’t hold other lists. Create a TickTick folder at the root first and the new list under it, or create the list in TickTick and it will show here after the next sync. |

    Scenario: A blank name never reaches TickTick
      Given TickTick is never asked to create a list
      When I create the context "  " under my context "Personal"
      Then the app answers 400

  Rule: A folder is created at the root, and takes lists

    Background:
      Given I synced the TickTick folders and lists as contexts

    Scenario: A TickTick folder is created once at the root, bound to it, and a list created under it goes in it
      Given TickTick creates the folder "Trips" as "f9", once
      And TickTick creates the list "Lisbon" in the folder "f9" as "l9", once
      When I create the TickTick folder "Trips"
      Then the app answers 201
      And the context I created is named "Trips", at the root, stored, and bound to the TickTick folder "f9"
      When I create the context "Lisbon" under my context "Trips"
      Then the app answers 201
      And the context I created is named "Lisbon", under "Trips", and bound to the TickTick list "l9"
      When TickTick now has these folders:
        | id | name     |
        | f1 | Personal |
        | f9 | Trips    |
      And TickTick now has these lists:
        | id | name            | folder |
        | l1 | Errands         | f1     |
        | l2 | Universal Inbox |        |
        | l9 | Lisbon          | f9     |
      And I sync the TickTick folders and lists as contexts
      Then the context "Lisbon" is the one I created
      And the context I created is named "Lisbon", under "Trips", and bound to the TickTick list "l9"

    Scenario: A failed folder creation is sent once and leaves no context
      Given TickTick answers the creation of a folder with the status 500, once
      When I remember my contexts
      And I create the TickTick folder "Trips"
      Then the app answers 502, with the message "Couldn’t create ‘Trips’ in TickTick, so nothing was created here. Please try again."
      And my contexts are exactly as I remembered them

    Scenario Outline: A folder is never created under another context
      Given TickTick is never asked to create a folder
      When I remember my contexts
      And I create the TickTick folder "Trips" under my context "<parent>"
      Then the app answers 409, with the message "TickTick folders sit at the root only, so a folder can’t be created under ‘<parent>’. Create the folder at the root instead."
      And my contexts are exactly as I remembered them

      Examples:
        | parent   |
        | Personal |
        | Errands  |

  Rule: A task is created in a TickTick list, and nested under a parent

    Background:
      Given I am connected to GitHub
      And I have a GitHub notification
      And GitHub accepts to mark that notification as done
      And I synced the TickTick folders and lists as contexts

    Scenario: A task created in a list context goes to that list, by its id
      Given TickTick creates the item "t_new" in the list "l1", once, as the task titled "Pack"
      When I create the task "Pack" from that notification, in my context "Errands"
      Then the app answers 200
      And the task I created is in the context "Errands"

    Scenario: A folder holds lists, not tasks
      Given TickTick is never asked to create a task
      When I create the task "Pack" from that notification, in my context "Personal"
      Then the app answers 400, with the message "‘Personal’ is a TickTick folder, which holds lists, not tasks. Choose one of its lists."

    Scenario: A task created under a parent is written with its parent, in the list of its parent, and reads back nested
      Given TickTick has these tasks:
        | id       | list | parent |
        | t_parent | l1   |        |
      And I sync my TickTick tasks, whatever the time since the last sync
      And TickTick creates the item "t_sub" in the list "l1", under the item "t_parent", once, as the task titled "Pack"
      When I create the task "Pack" from that notification, under the task of the TickTick item "t_parent"
      Then the app answers 200
      And the task I created is nested under the task of the TickTick item "t_parent", in its context, and its link names the item "t_sub"
