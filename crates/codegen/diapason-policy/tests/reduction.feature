Feature: Policy decisions preserve host restrictions
  Scenario: A grant cannot replace a denial
    Given a reachable effect with a delegated grant
    When a second unit denies the same effect
    Then the result is denied
