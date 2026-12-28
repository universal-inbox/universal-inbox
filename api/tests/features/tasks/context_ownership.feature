Feature: Contexts are written under their ownership
  Todoist owns the name and the parent of a mirrored context, Universal Inbox owns those of every
  other one. A context created under a mirrored parent exists in Todoist and here, or in neither.

  Background:
    Given I am signed in
    And I am connected to Todoist
    And these Todoist projects are mirrored as contexts:
      | id | name    | state    | parent |
      | W  | Work    | active   |        |
      | A  | Archive | archived |        |

  Rule: A context created under a mirrored parent is created in Todoist first

    Scenario: The project is created in Todoist under the project of the parent, then bound to the id Todoist gives it
      Given Todoist creates the project "Launch" under the project "W" as "NEW1", once
      When I create the context " Launch " under my context "Work"
      Then the app answers 201
      And the context I created is named "Launch", under "Work", and bound to the Todoist project "NEW1"
      When Todoist now lists these projects:
        | id   | name      | state    | parent |
        | W    | Work      | active   |        |
        | A    | Archive   | archived |        |
        | NEW1 | Launch v2 | active   | W      |
      And I sync the tasks of my Todoist connection again, which reports no item
      Then my contexts are, each with an empty note:
        | name      | project | mirrored | parent | status   |
        | Work      | W       | yes      |        | Active   |
        | Archive   | A       | yes      |        | Archived |
        | Launch v2 | NEW1    | yes      | Work   | Active   |
      And the context "Launch v2" is the one I created

    Scenario: A project that the sync mirrored first is returned, never duplicated
      Given these Todoist projects are mirrored as contexts:
        | id   | name   | state  | parent |
        | NEW1 | Launch | active | W      |
      And Todoist creates the project "Launch" under the project "W" as "NEW1", once
      When I remember my contexts
      And I create the context "Launch" under my context "Work"
      Then the app answers 201
      And the context I created is the context "Launch" that I already had
      And my contexts are exactly as I remembered them

    Scenario: Under a context of mine, nothing is sent to Todoist
      Given Todoist is never asked to create a project or an item
      And I own the context "Home", under no context
      When I create the context "Garden" under my context "Home"
      Then my contexts are, each with an empty note:
        | name    | project | mirrored | parent | status   |
        | Work    | W       | yes      |        | Active   |
        | Archive | A       | yes      |        | Archived |
        | Home    |         | no       |        | Active   |
        | Garden  |         | no       | Home   | Active   |

    Scenario Outline: When Todoist <failure> nothing is created here, and the user is told
      Given Todoist answers the creation of a project with <failure>
      When I remember my contexts
      And I create the context "Launch" under my context "Work"
      Then the app answers 502, with the message "Couldn’t create ‘Launch’ in Todoist, so nothing was created here. Please try again."
      And my contexts are exactly as I remembered them

      Examples:
        | failure                                |
        | an HTTP error                          |
        | a command error, about an invalid parent |

    Scenario: An archived parent takes no child
      Given Todoist is never asked to create a project or an item
      When I create the context "Launch" under my context "Archive"
      Then the app answers 409, with the message "‘Archive’ is archived in Todoist, so nothing can be added under it. Unarchive it in Todoist first, or choose another parent."

    Scenario Outline: A parent that is <parent> is refused, and nothing is created
      Given Todoist is never asked to create a project or an item
      When I remember my contexts
      And I create the context "Launch" under <parent>
      Then the app answers 400
      And my contexts are exactly as I remembered them

      Examples:
        | parent                        |
        | a context that does not exist |
        | a context of another user     |

    Scenario: A blank name is refused
      When I create the context "  "
      Then the app answers 400

  Rule: Todoist owns the name and the parent of a mirrored context

    Scenario: The name and the parent of a mirrored context are read-only, and the refusal names Todoist
      Given I own the context "Home", under no context
      And I remember my contexts
      When I rename my context "Work" to "Job"
      Then the app answers 409, with the message "‘Work’ is synced from Todoist, which owns its name. Rename it in Todoist and the new name will show here after the next sync."
      When I move my context "Work" under my context "Home"
      Then the app answers 409, with the message "‘Work’ is synced from Todoist, which owns where it sits. Move it in Todoist and the change will show here after the next sync."
      When I move my context "Work" under my context "Archive"
      Then the app answers 409, with the message "‘Work’ is synced from Todoist, which owns where it sits. Move it in Todoist and the change will show here after the next sync."
      And my contexts are exactly as I remembered them
      When I send back the current name and the root parent of my context "Work"
      Then the app answers 200
      And my contexts are exactly as I remembered them
      And the search of my contexts shows "Work" as mirrored from Todoist

    Scenario: A context of mine cannot move under a mirrored parent
      Given I own the context "Home", under no context
      When I move my context "Home" under my context "Work"
      Then the app answers 409, with the message "‘Home’ exists only in Universal Inbox and can’t be moved under ‘Work’, which is synced from Todoist. Create a new project under ‘Work’ instead and it will be added to Todoist too."

  Rule: Universal Inbox owns the name and the parent of its own contexts

    Scenario: A context of mine is renamed and moved, but never under itself or inside itself
      Given I own the context "Home", under no context
      And I own the context "Garden", under the context "Home"
      When I rename my context "Garden" to "Yard", and move it to the root
      Then the app answers 200
      And my context "Yard" has no parent
      When I move my context "Home" under my context "Yard"
      Then the app answers 200
      And my context "Home" is under the context "Yard"
      When I move my context "Yard" under my context "Home"
      Then the app answers 400, with the message "‘Yard’ can’t be moved under ‘Home’, because ‘Home’ is inside it. Choose another parent."
      When I move my context "Yard" under my context "Yard"
      Then the app answers 400, with the message "‘Yard’ can’t be moved under itself. Choose another parent."
      And my context "Yard" has no parent

    Scenario: A blank name is refused when renaming
      Given I own the context "Home", under no context
      When I rename my context "Home" to ""
      Then the app answers 400

    Scenario: Without billing, the contexts Universal Inbox owns are not limited
      Given I own the context "Home", under no context
      And I own the context "Garden", under no context
      When I create the context "Office" under my context "Home"
      Then the app answers 201
