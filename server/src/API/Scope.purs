-- | Code scope: which modules a read covers.
-- |
-- | The loader records the Cabal component that compiles each module in
-- | `modules.component_kind` (lib | exe | test | bench | flib, or NULL when the
-- | backend does not know it). Test and benchmark code is non-production.
-- | Clients select the scope with the `scope` query parameter:
-- |
-- |   scope=production  only modules whose component kind is not test or bench
-- |   scope=all         every module (also the default when absent)
module API.Scope
  ( CodeScope(..)
  , parseCodeScope
  , moduleInScope
  , productionModule
  ) where

import Prelude

import Data.Either (Either(..))
import Data.Maybe (Maybe(..))

-- | The set of modules a read covers.
data CodeScope = AllCode | ProductionCode

derive instance eqCodeScope :: Eq CodeScope

-- | Parse the `scope` query parameter. An unknown value is an error, so a
-- | typo cannot silently widen the result.
parseCodeScope :: Maybe String -> Either String CodeScope
parseCodeScope = case _ of
  Nothing -> Right AllCode
  Just "all" -> Right AllCode
  Just "production" -> Right ProductionCode
  Just other -> Left ("unknown scope '" <> other <> "' (expected 'production' or 'all')")

-- | SQL predicate: the `modules` row under `alias` is in the scope.
moduleInScope :: CodeScope -> String -> String
moduleInScope = case _ of
  AllCode -> const "TRUE"
  ProductionCode -> productionModule

-- | SQL predicate: the `modules` row under `alias` is production code.
-- | A NULL kind (unknown) counts as production.
productionModule :: String -> String
productionModule alias =
  "(" <> alias <> ".component_kind IS NULL OR "
    <> alias <> ".component_kind NOT IN ('test', 'bench'))"
